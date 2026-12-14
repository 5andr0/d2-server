use d2_server::unit_timers::{
    DelayedUnitTimers, TimerError, TimerFamily,
    TimerFamily::{Item, Missile, Monster, Object, Player},
    UnitTimer,
};

// Authored identities only need equality for cancellation.
#[derive(PartialEq)]
struct Key(u16);

type Timer = UnitTimer<Key, &'static str>;
type Queue = DelayedUnitTimers<Key, &'static str>;

fn timer(family: TimerFamily, unit: u16, kind: u8, arg1: i32, callback: &'static str) -> Timer {
    Timer {
        family,
        unit: Key(unit),
        kind,
        arg1,
        arg2: 0,
        callback,
    }
}

fn callbacks(queue: &mut Queue, frame: i32) -> Vec<&'static str> {
    let mut trace = Vec::new();
    queue
        .dispatch(frame, |_, entry| trace.push(entry.callback))
        .unwrap();
    trace
}

#[test]
fn admits_absolute_frames_and_preserves_callback_arguments() {
    let mut queue = Queue::default();
    for (request, due, unit, kind, arg1, arg2, label) in [
        (-2, 21, 41, 14, -1234, i32::MAX, "past"),
        (20, 21, 42, 0, 0, i32::MIN, "current"),
        (21, 21, 43, 7, 42, -7, "next"),
        (84, 84, 44, 1, 0, 0, "future"),
    ] {
        let entry = Timer {
            arg2,
            ..timer(Player, unit, kind, arg1, label)
        };
        assert_eq!(queue.schedule(20, request, entry), Ok(due));
    }
    assert!(callbacks(&mut queue, 20).is_empty());
    let mut trace = Vec::new();
    queue
        .dispatch(21, |_, t| {
            trace.push((t.family, t.unit.0, t.kind, t.arg1, t.arg2, t.callback));
        })
        .unwrap();
    assert_eq!(
        trace,
        [
            (Player, 41, 14, -1234, i32::MAX, "past"),
            (Player, 42, 0, 0, i32::MIN, "current"),
            (Player, 43, 7, 42, -7, "next"),
        ]
    );
    assert_eq!(callbacks(&mut queue, 84), ["future"]);
}

#[test]
fn equal_deadlines_follow_family_order_and_fifo_within_each_family() {
    let mut queue = Queue::default();
    for (family, unit, label) in [
        (Item, 90, "i1"),
        (Object, 90, "o1"),
        (Monster, 90, "m1"),
        (Player, 90, "p1"),
        (Missile, 90, "s1"),
        (Item, 10, "i2"),
        (Object, 10, "o2"),
        (Monster, 10, "m2"),
        (Player, 10, "p2"),
        (Missile, 10, "s2"),
    ] {
        queue
            .schedule(8, 9, timer(family, unit, 4, 1, label))
            .unwrap();
    }
    assert_eq!(
        callbacks(&mut queue, 9),
        ["s1", "s2", "p1", "p2", "m1", "m2", "o1", "o2", "i1", "i2"]
    );
    assert!(callbacks(&mut queue, 9).is_empty());
}

#[test]
fn aliased_deadlines_require_the_exact_frame_even_after_a_skipped_tick() {
    let mut queue = Queue::default();
    for (due, label) in [(131, "far"), (3, "first"), (67, "skipped"), (3, "second")] {
        queue
            .schedule(0, due, timer(Player, 3, 5, 0, label))
            .unwrap();
    }
    assert_eq!(callbacks(&mut queue, 3), ["first", "second"]);
    assert!(callbacks(&mut queue, 68).is_empty());
    assert_eq!(callbacks(&mut queue, 131), ["far"]);
    assert!(callbacks(&mut queue, 195).is_empty());
    // Visiting the skipped label explicitly distinguishes retention from dropping.
    assert_eq!(callbacks(&mut queue, 67), ["skipped"]);
    assert!(callbacks(&mut queue, 67).is_empty());
}

#[test]
fn nonzero_selector_removes_every_matching_arg1_across_deadlines() {
    let mut queue = Queue::default();
    for (due, family, unit, kind, arg1, arg2, label) in [
        (15, Object, 1, 8, -9, 0, "remove first"),
        (16, Object, 1, 8, -9, 77, "remove later"),
        (15, Object, 1, 8, -9, -99, "remove duplicate"),
        (15, Object, 1, 8, 0, -9, "zero arg1"),
        (15, Object, 1, 8, 9, -9, "positive arg1"),
        (15, Object, 2, 8, -9, 0, "other unit"),
        (15, Object, 1, 7, -9, 0, "other kind"),
        (15, Item, 1, 8, -9, 0, "other family"),
    ] {
        let entry = Timer {
            arg2,
            ..timer(family, unit, kind, arg1, label)
        };
        queue.schedule(10, due, entry).unwrap();
    }
    queue.cancel(Object, &Key(1), 8, -9);
    assert_eq!(
        callbacks(&mut queue, 15),
        [
            "zero arg1",
            "positive arg1",
            "other unit",
            "other kind",
            "other family"
        ]
    );
    assert!(callbacks(&mut queue, 16).is_empty());
}

#[test]
fn zero_selector_removes_all_arg1_values_for_only_the_selected_unit_and_kind() {
    let mut queue = Queue::default();
    for (due, family, unit, kind, arg1, label) in [
        (9, Monster, 1, 3, -9, "negative"),
        (9, Monster, 1, 3, 0, "zero"),
        (73, Monster, 1, 3, 71, "positive"),
        (9, Monster, 1, 4, 0, "other kind"),
        (9, Monster, 2, 3, 0, "other unit"),
        (73, Object, 1, 3, 71, "other family"),
    ] {
        queue
            .schedule(0, due, timer(family, unit, kind, arg1, label))
            .unwrap();
    }
    queue.cancel(Monster, &Key(1), 3, 0);
    assert_eq!(callbacks(&mut queue, 9), ["other kind", "other unit"]);
    assert_eq!(callbacks(&mut queue, 73), ["other family"]);
}

#[test]
fn callback_edits_cancel_the_successor_and_later_family_then_rearm_in_order() {
    let mut queue = Queue::default();
    for entry in [
        timer(Missile, 1, 6, 8, "running"),
        timer(Missile, 1, 6, 8, "immediate successor"),
        timer(Missile, 2, 6, 8, "sibling"),
        timer(Item, 3, 6, 0, "cancel before item pass"),
        timer(Item, 4, 6, 0, "last"),
    ] {
        queue.schedule(0, 10, entry).unwrap();
    }
    let mut trace = Vec::new();
    queue
        .dispatch(10, |edits, t| {
            trace.push(t.callback);
            if t.callback == "running" {
                edits.cancel(t.family, &t.unit, t.kind, t.arg1);
                edits.cancel(Item, &Key(3), 6, 0);
                assert_eq!(edits.schedule(10, timer(Item, 3, 6, 5, "discard")), Ok(11));
                edits.cancel(Item, &Key(3), 6, 5);
                assert_eq!(
                    edits.schedule(10, timer(Item, 3, 6, 5, "replacement")),
                    Ok(11)
                );
                assert_eq!(
                    edits.schedule(2, timer(Missile, 1, 6, 8, "rearmed")),
                    Ok(11)
                );
            }
        })
        .unwrap();
    assert_eq!(trace, ["running", "sibling", "last"]);
    assert!(callbacks(&mut queue, 10).is_empty());
    assert_eq!(callbacks(&mut queue, 11), ["rearmed", "replacement"]);
    assert!(callbacks(&mut queue, 11).is_empty());
}

#[test]
fn signed_boundaries_with_valid_bucket_indices_are_admitted() {
    let mut queue = Queue::default();
    for (now, request, due, label) in [
        (-65, -65, -64, "negative multiple"),
        (-1, -2, 0, "zero"),
        (i32::MAX - 1, i32::MAX, i32::MAX, "largest"),
    ] {
        assert_eq!(
            queue.schedule(now, request, timer(Player, 1, 0, 0, label)),
            Ok(due)
        );
        assert_eq!(callbacks(&mut queue, due), [label]);
    }
}

// Recurring timers use a separate path. Reject them, invalid indices and frame
// overflow without disturbing pending work in the delayed queue.
#[test]
fn rust_errors_refuse_invalid_requests_without_disturbing_queued_work() {
    use TimerError::{FrameOverflow, InvalidBucket, InvalidKind, RecurringRequest};

    let mut queue = Queue::default();
    queue
        .schedule(3, 4, timer(Item, 1, 0, 0, "retained"))
        .unwrap();
    for (now, request, kind, error) in [
        (3, 4, 15, InvalidKind),
        (3, -1, u8::MAX, InvalidKind),
        (3, -1, 14, RecurringRequest),
        (-8, -7, 0, InvalidBucket),
        (i32::MAX, 1, 0, FrameOverflow),
    ] {
        assert_eq!(
            queue.schedule(now, request, timer(Item, 1, kind, 0, "rejected")),
            Err(error)
        );
    }
    assert_eq!(
        queue.dispatch(-7, |_, _| panic!("invalid frame ran a callback")),
        Err(InvalidBucket)
    );
    assert_eq!(callbacks(&mut queue, 4), ["retained"]);
}
