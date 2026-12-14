use std::num::NonZeroU32;

use d2_server::admission_readiness::{
    ControlledPlayer, RealizedNeighbor, RoomSnapshot, Waiting, evaluate,
};
use d2_server::multi_peer::{ConnectionId, Peer, PeerIdentity};

fn player(identity: u16, connection: u64, unit_id: u32) -> ControlledPlayer {
    ControlledPlayer {
        owner: Peer {
            identity: PeerIdentity(identity),
            connection: ConnectionId(connection),
        },
        unit_id: NonZeroU32::new(unit_id).unwrap(),
    }
}

fn neighbor(room: u16, initialized: bool) -> RealizedNeighbor<u16> {
    RealizedNeighbor { room, initialized }
}

fn check_room_failure(expected_count: u32, realized: &[RealizedNeighbor<u16>], reason: Waiting) {
    let room = RoomSnapshot {
        expected_count,
        realized,
    };
    let result = evaluate(room, player(7, 42, 900), || {
        panic!("room failure must skip controlled-player resolution")
    });
    assert_eq!(result, Err(reason));
}

// Only the lookup inside the readiness predicate is counted here.
fn check_player_lookup(
    expected_count: u32,
    realized: &[RealizedNeighbor<u16>],
    current: Option<ControlledPlayer>,
    expected_result: Result<(), Waiting>,
) {
    let room = RoomSnapshot {
        expected_count,
        realized,
    };
    let mut lookups = 0;
    let result = evaluate(room, player(7, 42, 900), || {
        lookups += 1;
        current
    });
    assert_eq!(lookups, 1);
    assert_eq!(result, expected_result);
}

#[test]
fn missing_neighbor_takes_precedence_over_unset_flag() {
    check_room_failure(
        3,
        &[neighbor(50, false), neighbor(12, true)],
        Waiting::CountMismatch {
            expected: 3,
            realized: 2,
        },
    );
}

#[test]
fn excess_neighbor_takes_precedence_over_unset_flag() {
    check_room_failure(
        1,
        &[neighbor(50, false), neighbor(12, true)],
        Waiting::CountMismatch {
            expected: 1,
            realized: 2,
        },
    );
}

#[test]
fn matching_counts_report_first_uninitialized_neighbor_in_list_order() {
    let mut realized = [
        neighbor(50, false),
        neighbor(90, false),
        neighbor(12, false),
    ];
    for index in 0..realized.len() {
        check_room_failure(3, &realized, Waiting::UninitializedNeighbor { index });
        realized[index].initialized = true;
    }
}

#[test]
fn empty_neighborhood_requires_a_controlled_player() {
    check_player_lookup(0, &[], None, Err(Waiting::ControlledPlayerUnresolved));
}

#[test]
fn empty_neighborhood_accepts_the_current_player() {
    check_player_lookup(0, &[], Some(player(7, 42, 900)), Ok(()));
}

#[test]
fn initialized_neighborhood_with_no_controlled_player_waits() {
    check_player_lookup(
        1,
        &[neighbor(12, true)],
        None,
        Err(Waiting::ControlledPlayerUnresolved),
    );
}

// Readiness requires a control unit matching the peer identity, connection
// generation and unit ID.
#[test]
fn different_peer_identity_waits() {
    check_player_lookup(
        1,
        &[neighbor(12, true)],
        Some(player(8, 42, 900)),
        Err(Waiting::ControlledPlayerUnresolved),
    );
}

#[test]
fn previous_connection_for_the_same_peer_and_unit_waits() {
    check_player_lookup(
        1,
        &[neighbor(12, true)],
        Some(player(7, 41, 900)),
        Err(Waiting::ControlledPlayerUnresolved),
    );
}

#[test]
fn different_unit_on_the_current_connection_waits() {
    check_player_lookup(
        1,
        &[neighbor(12, true)],
        Some(player(7, 42, 901)),
        Err(Waiting::ControlledPlayerUnresolved),
    );
}

#[test]
fn initialized_entries_with_matching_counts_and_current_player_are_ready() {
    let realized = [neighbor(50, true), neighbor(12, true), neighbor(50, true)];
    check_player_lookup(3, &realized, Some(player(7, 42, 900)), Ok(()));
}
