//! Check room retirement eligibility independently of the world. `Err` signals
//! invalid state and `Ok(false)` means the room must stay active.
//!
//! Each present room has a valid extended record. The fixture supplies the
//! portal flag, unsigned status, level type (town, summit or ordinary) and
//! the ordered statuses of all extended rooms on that level.

use std::cell::Cell;
use std::iter;

use d2_server::room_untile::{
    ActSide, DungeonMode, LevelClass, UntileError, UntileLevel, UntileRoom, can_untile,
};

fn level(class: LevelClass, dungeon: Option<DungeonMode>) -> UntileLevel {
    UntileLevel { dungeon, class }
}

fn room(portal_hold: bool, status: u8, level: Option<UntileLevel>) -> UntileRoom {
    UntileRoom {
        portal_hold,
        status,
        level,
    }
}

fn without_scan(act: Option<ActSide>, room: Option<UntileRoom>) -> Result<bool, UntileError> {
    can_untile(act, room, || -> [u8; 0] {
        panic!("this branch must never request the level statuses")
    })
}

#[test]
fn act_and_side_are_checked_before_the_room() {
    for room in [None, Some(room(true, 2, None))] {
        assert_eq!(without_scan(None, room), Err(UntileError::MissingAct));
        assert_eq!(
            without_scan(Some(ActSide::Client), room),
            Err(UntileError::ClientAct)
        );
    }
    assert_eq!(
        without_scan(Some(ActSide::Server), None),
        Err(UntileError::MissingRoom)
    );
}

#[test]
fn portal_hold_vetoes_before_level_and_dungeon_checks() {
    let class = LevelClass::Protected;
    for level in [
        None,
        Some(level(class, None)),
        Some(level(class, Some(DungeonMode::FlagOneSet))),
        Some(level(class, Some(DungeonMode::Server))),
    ] {
        assert_eq!(
            without_scan(Some(ActSide::Server), Some(room(true, 2, level))),
            Ok(false)
        );
    }
}

#[test]
fn level_and_dungeon_errors_precede_the_current_status_gate() {
    let class = LevelClass::Ordinary;
    for status in [0, 1, 2] {
        for (level, error) in [
            (None, UntileError::MissingLevel),
            (Some(level(class, None)), UntileError::MissingDungeon),
            (
                Some(level(class, Some(DungeonMode::FlagOneSet))),
                UntileError::DungeonFlagOneSet,
            ),
        ] {
            assert_eq!(
                without_scan(Some(ActSide::Server), Some(room(false, status, level))),
                Err(error)
            );
        }
    }
}

#[test]
fn ordinary_level_uses_only_the_current_unsigned_byte() {
    let level = Some(level(LevelClass::Ordinary, Some(DungeonMode::Server)));
    for status in u8::MIN..=u8::MAX {
        assert_eq!(
            without_scan(Some(ActSide::Server), Some(room(false, status, level))),
            Ok(!matches!(status, 0 | 1)),
            "current status {status}"
        );
    }
}

#[test]
fn current_veto_skips_even_a_protected_level_scan() {
    let level = Some(level(LevelClass::Protected, Some(DungeonMode::Server)));
    for status in [0, 1] {
        assert_eq!(
            without_scan(Some(ActSide::Server), Some(room(false, status, level))),
            Ok(false)
        );
    }
}

// Both variants represent members of the caller's extended-room list.
enum ExtendedRoom {
    Active(u8),
    Unrealized(u8),
}

fn check_scan(entries: Vec<ExtendedRoom>, eligible: bool, expected_next_calls: usize) {
    let supplier_calls = Cell::new(0);
    let next_calls = Cell::new(0);
    let mut entries = entries.into_iter();
    let statuses = iter::from_fn(|| {
        next_calls.set(next_calls.get() + 1);
        entries.next().map(|entry| match entry {
            ExtendedRoom::Active(status) | ExtendedRoom::Unrealized(status) => status,
        })
    });
    let level = level(LevelClass::Protected, Some(DungeonMode::Server));
    let result = can_untile(
        Some(ActSide::Server),
        Some(room(false, 2, Some(level))),
        || {
            supplier_calls.set(supplier_calls.get() + 1);
            statuses
        },
    );
    assert_eq!(result, Ok(eligible));
    assert_eq!(supplier_calls.get(), 1);
    // Includes the terminal None exactly when the list is exhausted.
    assert_eq!(next_calls.get(), expected_next_calls);
}

#[test]
fn protected_level_stops_at_the_first_blocking_extended_room() {
    use ExtendedRoom::{Active, Unrealized};
    check_scan(vec![Active(0), Active(2)], false, 1);
    check_scan(vec![Active(2), Unrealized(1), Active(0)], false, 2);
    check_scan(vec![Unrealized(255), Active(2), Active(0)], false, 3);
}

#[test]
fn protected_level_exhausts_all_passing_extended_rooms() {
    use ExtendedRoom::{Active, Unrealized};
    check_scan(vec![Active(2), Unrealized(128), Active(255)], true, 4);
}

#[test]
fn protected_level_requests_and_exhausts_an_empty_list() {
    check_scan(Vec::new(), true, 1);
}
