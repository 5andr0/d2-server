//! Track mixed timer dispatches by registration label and callback.

use d2_server::unit_timers::TimerFamily::{Item, Missile, Monster, Object, Player};
use d2_server::unit_timers::mixed::{UnitTimerEdits, UnitTimerQueue};
use d2_server::unit_timers::{TimerError, TimerFamily, UnitTimer};

type Timer = UnitTimer<u16, Option<u8>>;
type Queue = UnitTimerQueue<u16, u8>;

fn timer(family: TimerFamily, label: i32) -> Timer {
    UnitTimer {
        family,
        unit: 17,
        kind: 14,
        arg1: 5,
        arg2: label,
        callback: Some(31),
    }
}

fn visit(
    queue: &mut Queue,
    frame: i32,
    mut edit: impl FnMut(&mut UnitTimerEdits<'_, u16, u8>, &Timer),
) -> Vec<i32> {
    let mut labels = Vec::new();
    queue
        .dispatch(frame, |edits, entry| {
            labels.push(entry.arg2);
            edit(edits, entry);
        })
        .unwrap();
    labels
}

fn labels(queue: &mut Queue, frame: i32) -> Vec<i32> {
    visit(queue, frame, |_, _| {})
}

#[test]
fn sentinel_discards_override_and_explicit_trigger_preserves_selection() {
    let mut queue = Queue::default();
    queue
        .trigger(Timer {
            callback: None,
            ..timer(Player, 10)
        })
        .unwrap();
    assert_eq!(
        queue.schedule(
            69,
            -1,
            Timer {
                arg1: -9,
                ..timer(Player, 20)
            }
        ),
        Ok(-1)
    );
    queue.trigger(timer(Player, 30)).unwrap();
    assert_eq!(queue.schedule(69, 70, timer(Player, 40)), Ok(70));

    let mut selections = Vec::new();
    let seen = visit(&mut queue, 70, |_, entry| {
        selections.push((
            entry.family,
            entry.unit,
            entry.kind,
            entry.arg1,
            entry.arg2,
            entry.callback,
        ));
    });
    assert_eq!(seen, [30, 20, 10, 40]);
    assert_eq!(
        selections,
        [
            (Player, 17, 14, 5, 30, Some(31)),
            (Player, 17, 14, -9, 20, None),
            (Player, 17, 14, 5, 10, None),
            (Player, 17, 14, 5, 40, Some(31)),
        ]
    );
    assert_eq!(labels(&mut queue, 76), [30, 20, 10]);
}

#[test]
fn every_family_drains_its_recurring_head_then_its_due_fifo() {
    let mut queue = Queue::default();
    for (family, role) in [
        (Item, 40),
        (Object, 30),
        (Monster, 20),
        (Player, 10),
        (Missile, 0),
    ] {
        queue.schedule(11, 12, timer(family, role + 3)).unwrap();
        queue.trigger(timer(family, role + 1)).unwrap();
        queue.schedule(11, 12, timer(family, role + 4)).unwrap();
        queue.trigger(timer(family, role + 2)).unwrap();
    }
    assert_eq!(
        labels(&mut queue, 12),
        [
            2, 1, 3, 4, 12, 11, 13, 14, 22, 21, 23, 24, 32, 31, 33, 34, 42, 41, 43, 44
        ]
    );
    assert_eq!(
        labels(&mut queue, 13),
        [2, 1, 12, 11, 22, 21, 32, 31, 42, 41]
    );
}

#[test]
fn edits_from_recurring_and_due_calls_see_only_family_heads_yet_to_be_read() {
    let mut queue = Queue::default();
    queue.trigger(timer(Player, 1)).unwrap();
    queue.trigger(timer(Player, 2)).unwrap();
    queue.schedule(39, 40, timer(Player, 3)).unwrap();
    queue.trigger(timer(Item, 4)).unwrap();
    queue.schedule(39, 40, timer(Item, 5)).unwrap();

    let first = visit(&mut queue, 40, |edits, entry| match entry.arg2 {
        2 => {
            edits.trigger(timer(Player, 6)).unwrap();
            assert_eq!(edits.schedule(-1, timer(Item, 7)), Ok(-1));
        }
        3 => {
            edits.trigger(timer(Player, 8)).unwrap();
            edits.trigger(timer(Item, 9)).unwrap();
            assert_eq!(edits.schedule(40, timer(Item, 10)), Ok(41));
        }
        7 => assert_eq!(entry.callback, None),
        5 => {
            edits.trigger(timer(Missile, 11)).unwrap();
        }
        _ => {}
    });
    assert_eq!(first, [2, 1, 3, 9, 7, 4, 5]);
    assert_eq!(labels(&mut queue, 41), [11, 8, 6, 2, 1, 9, 7, 4, 10]);
}

#[test]
fn removing_current_and_consecutive_successors_resumes_at_surviving_link() {
    let mut queue = Queue::default();
    for (label, arg1) in [(1, 9), (2, 7), (3, 7), (4, 7), (5, 8)] {
        queue
            .trigger(Timer {
                arg1,
                ..timer(Monster, label)
            })
            .unwrap();
    }
    queue
        .schedule(
            15,
            16,
            Timer {
                arg1: 7,
                ..timer(Monster, 6)
            },
        )
        .unwrap();
    queue.schedule(15, 16, timer(Monster, 7)).unwrap();

    let seen = visit(&mut queue, 16, |edits, entry| {
        if entry.arg2 == 4 {
            edits.cancel(Monster, &17, 14, 7);
            // Re-register the same payload. This occurrence belongs to the next pass.
            edits
                .trigger(Timer {
                    arg1: 7,
                    ..timer(Monster, 4)
                })
                .unwrap();
            assert_eq!((entry.arg1, entry.arg2), (7, 4));
        }
    });
    assert_eq!(seen, [5, 4, 1, 7]);
    assert_eq!(labels(&mut queue, 17), [4, 5, 1]);
}

#[test]
fn exact_and_wildcard_selectors_preserve_other_units_kinds_and_families() {
    for selector in [-7, 0] {
        let mut queue = Queue::default();
        for (family, unit, kind, arg1, label) in [
            (Object, 17, 14, -7, 1),
            (Object, 17, 14, 0, 2),
            (Object, 17, 14, 9, 3),
            (Object, 18, 14, -7, 4),
            (Object, 17, 13, -7, 5),
            (Item, 17, 14, -7, 6),
        ] {
            let make = |label| Timer {
                unit,
                kind,
                arg1,
                ..timer(family, label)
            };
            queue.trigger(make(label)).unwrap();
            queue.schedule(20, 21, make(label + 10)).unwrap();
            queue.schedule(20, 22, make(label + 20)).unwrap();
        }
        queue.cancel(Object, &17, 14, selector);
        let first = labels(&mut queue, 21);
        let second = labels(&mut queue, 22);
        if selector == -7 {
            assert_eq!(first, [5, 4, 3, 2, 12, 13, 14, 15, 6, 16]);
            assert_eq!(second, [5, 4, 3, 2, 22, 23, 24, 25, 6, 26]);
        } else {
            assert_eq!(first, [5, 4, 14, 15, 6, 16]);
            assert_eq!(second, [5, 4, 24, 25, 6, 26]);
        }
    }
}

#[test]
fn rust_errors_leave_valid_recurring_and_delayed_work_intact() {
    let mut queue = Queue::default();
    assert_eq!(queue.schedule(i32::MAX, -1, timer(Player, 1)), Ok(-1));
    queue.schedule(11, 12, timer(Player, 2)).unwrap();
    for kind in [15, u8::MAX] {
        let invalid = || Timer {
            kind,
            ..timer(Player, 3)
        };
        assert_eq!(queue.trigger(invalid()), Err(TimerError::InvalidKind));
        assert_eq!(
            queue.schedule(11, -1, invalid()),
            Err(TimerError::InvalidKind)
        );
        assert_eq!(
            queue.schedule(11, 12, invalid()),
            Err(TimerError::InvalidKind)
        );
    }
    assert_eq!(
        queue.schedule(-2, -2, timer(Player, 4)),
        Err(TimerError::InvalidBucket)
    );
    assert_eq!(
        queue.schedule(i32::MAX, 1, timer(Player, 5)),
        Err(TimerError::FrameOverflow)
    );
    assert_eq!(
        queue.dispatch(-2, |_, _| panic!("unexpected callback")),
        Err(TimerError::InvalidBucket)
    );
    assert_eq!(labels(&mut queue, 12), [1, 2]);
    assert_eq!(labels(&mut queue, 13), [1]);
}
