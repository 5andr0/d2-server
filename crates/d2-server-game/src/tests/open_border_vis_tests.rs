use std::io;

use crate::preset_resources::room_graph::{
    DestinationLoader, LogicalLevel, LogicalRoom, RoomId, UnsupportedVis, VisSlotResult,
    resolve_open_border_vis,
};

const SOURCE: i32 = 41;
const TARGET: i32 = 73;
const SECOND_TARGET: i32 = 29;
const OPEN_BORDERS: [i32; 8] = [-1; 8];

fn vis_flag(slot: usize) -> u32 {
    0x10 << slot
}

fn room(level: i32, index: usize, origin: [i32; 2], size: [i32; 2], flags: u32) -> LogicalRoom {
    LogicalRoom {
        id: RoomId { level, room: index },
        origin,
        size,
        flags,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LoadEvent {
    Lookup(i32),
    Generate(i32),
}

#[derive(Default)]
struct FixtureLoader {
    pending: Vec<LogicalLevel>,
    generated: Vec<LogicalLevel>,
    events: Vec<LoadEvent>,
    missing_error: Option<i32>,
}

impl FixtureLoader {
    fn with_pending(pending: Vec<LogicalLevel>) -> Self {
        Self {
            pending,
            ..Self::default()
        }
    }
}

impl DestinationLoader for FixtureLoader {
    fn load_or_generate(&mut self, level_id: i32) -> io::Result<Option<&LogicalLevel>> {
        self.events.push(LoadEvent::Lookup(level_id));
        if self.missing_error == Some(level_id) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "fixture lookup failed",
            ));
        }
        if let Some(index) = self.pending.iter().position(|level| level.id == level_id) {
            self.events.push(LoadEvent::Generate(level_id));
            self.generated.push(self.pending.remove(index));
        }
        Ok(self.generated.iter().find(|level| level.id == level_id))
    }
}

#[test]
fn cold_interior_resolves_empty_then_reuses_the_generated_destination() {
    let interior = room(SOURCE, 0, [0, 0], [4, 4], vis_flag(4));
    let seam = room(SOURCE, 1, [113, 75], [4, 4], vis_flag(4));
    let destination = room(TARGET, 0, [120, 75], [4, 4], vis_flag(2));
    let mut loader = FixtureLoader::with_pending(vec![LogicalLevel {
        id: TARGET,
        vis: [0, 0, SOURCE, 0, 0, 0, 0, 0],
        rooms: vec![destination],
    }]);
    let vis = [0, 0, 0, 0, TARGET, 0, 0, 0];

    let cold =
        resolve_open_border_vis(&interior, &[interior], &vis, &OPEN_BORDERS, &mut loader).unwrap();
    assert_eq!(
        loader.events,
        [LoadEvent::Lookup(TARGET), LoadEvent::Generate(TARGET)]
    );
    assert_eq!(cold.near_rooms, [interior.id]);
    assert_eq!(
        cold.slots,
        [
            VisSlotResult::Inactive,
            VisSlotResult::Inactive,
            VisSlotResult::Inactive,
            VisSlotResult::Inactive,
            VisSlotResult::ResolvedEmpty {
                destination: TARGET
            },
            VisSlotResult::Inactive,
            VisSlotResult::Inactive,
            VisSlotResult::Inactive,
        ]
    );

    let warm = resolve_open_border_vis(&seam, &[seam], &vis, &OPEN_BORDERS, &mut loader).unwrap();
    assert_eq!(
        loader.events,
        [
            LoadEvent::Lookup(TARGET),
            LoadEvent::Generate(TARGET),
            LoadEvent::Lookup(TARGET),
        ]
    );
    assert_eq!(
        warm.slots[4],
        VisSlotResult::ResolvedMatches {
            destination: TARGET,
            reciprocal_slot: 2,
            appended: vec![destination.id],
        }
    );
    assert_eq!(warm.near_rooms, [seam.id, destination.id]);
}

#[test]
fn open_border_requires_both_axis_gaps_below_six_and_the_reciprocal_bit() {
    let source = room(SOURCE, 0, [20, 30], [7, 9], vis_flag(6));
    let reciprocal = vis_flag(2);
    let far_corner = room(TARGET, 7, [32, 44], [4, 7], reciprocal);
    let near_corner = room(TARGET, 2, [11, 18], [4, 7], reciprocal);
    let mut loader = FixtureLoader::with_pending(vec![LogicalLevel {
        id: TARGET,
        vis: [0, 0, SOURCE, 0, 0, 0, 0, 0],
        rooms: vec![
            room(TARGET, 1, [33, 44], [4, 7], reciprocal),
            far_corner,
            room(TARGET, 3, [32, 45], [4, 7], reciprocal),
            room(TARGET, 4, [10, 18], [4, 7], reciprocal),
            room(TARGET, 5, [11, 17], [4, 7], reciprocal),
            room(TARGET, 6, [27, 30], [4, 7], vis_flag(3)),
            near_corner,
        ],
    }]);

    let vis = [0, 0, 0, 0, 0, 0, TARGET, 0];
    let graph =
        resolve_open_border_vis(&source, &[source], &vis, &OPEN_BORDERS, &mut loader).unwrap();
    assert_eq!(
        graph.slots[6],
        VisSlotResult::ResolvedMatches {
            destination: TARGET,
            reciprocal_slot: 2,
            appended: vec![far_corner.id, near_corner.id],
        }
    );
    assert_eq!(graph.near_rooms, [near_corner.id, source.id, far_corner.id]);
}

#[test]
fn first_successful_reciprocal_slot_appends_all_matches_and_reorders_each_append() {
    let source = room(SOURCE, 0, [0, 0], [4, 4], vis_flag(5));
    let first = room(TARGET, 9, [-8, 4], [4, 4], vis_flag(2));
    let second = room(TARGET, 3, [-8, -8], [4, 4], vis_flag(2));
    let mut loader = FixtureLoader::with_pending(vec![LogicalLevel {
        id: TARGET,
        vis: [SOURCE, SECOND_TARGET, SOURCE, SOURCE, 0, 0, 0, 0],
        rooms: vec![
            room(TARGET, 1, [20, 20], [4, 4], vis_flag(0)),
            room(TARGET, 2, [1, 1], [4, 4], vis_flag(1)),
            first,
            room(TARGET, 4, [2, 1], [4, 4], vis_flag(3)),
            second,
        ],
    }]);

    let vis = [0, 0, 0, 0, 0, TARGET, 0, 0];
    let graph =
        resolve_open_border_vis(&source, &[source], &vis, &OPEN_BORDERS, &mut loader).unwrap();
    assert_eq!(
        graph.slots[5],
        VisSlotResult::ResolvedMatches {
            destination: TARGET,
            reciprocal_slot: 2,
            appended: vec![first.id, second.id],
        }
    );
    // The first append swaps [source, first]. Starting both reorder passes with
    // [source, first, second] would instead leave source before first.
    assert_eq!(graph.near_rooms, [second.id, first.id, source.id]);
}

#[test]
fn source_slots_follow_flag_order_and_keep_all_logical_room_identities() {
    let source = room(SOURCE, 9, [23, -9], [4, 4], vis_flag(1) | vis_flag(5));
    let local = room(SOURCE, 7, [19, -9], [4, 4], 0);
    let first = room(TARGET, 7, [26, -9], [4, 4], vis_flag(0));
    let second = room(SECOND_TARGET, 7, [26, -9], [4, 4], vis_flag(7));
    let mut loader = FixtureLoader::with_pending(vec![
        LogicalLevel {
            id: SECOND_TARGET,
            vis: [0, 0, 0, 0, 0, 0, 0, SOURCE],
            rooms: vec![second],
        },
        LogicalLevel {
            id: TARGET,
            vis: [SOURCE, 0, 0, 0, 0, 0, 0, 0],
            rooms: vec![first],
        },
    ]);

    let vis = [0, TARGET, 0, 0, 0, SECOND_TARGET, 0, 0];
    let graph =
        resolve_open_border_vis(&source, &[local, source], &vis, &OPEN_BORDERS, &mut loader)
            .unwrap();
    assert_eq!(
        loader.events,
        [
            LoadEvent::Lookup(TARGET),
            LoadEvent::Generate(TARGET),
            LoadEvent::Lookup(SECOND_TARGET),
            LoadEvent::Generate(SECOND_TARGET),
        ]
    );
    assert_eq!(
        graph.slots[1],
        VisSlotResult::ResolvedMatches {
            destination: TARGET,
            reciprocal_slot: 0,
            appended: vec![first.id],
        }
    );
    assert_eq!(
        graph.slots[5],
        VisSlotResult::ResolvedMatches {
            destination: SECOND_TARGET,
            reciprocal_slot: 7,
            appended: vec![second.id],
        }
    );
    assert_eq!(graph.near_rooms, [local.id, source.id, first.id, second.id]);

    // The caller has realized two rooms. The local room and the first target
    // still have distinct logical entries despite sharing a local room index.
    let present = [second.id, source.id];
    let realized: Vec<_> = graph
        .near_rooms
        .iter()
        .copied()
        .filter(|id| present.contains(id))
        .collect();
    assert_eq!(realized, [source.id, second.id]);
}

#[test]
fn actual_warp_unavailable_geometry_and_complete_empty_level_are_distinct() {
    let source = room(
        SOURCE,
        0,
        [0, 0],
        [4, 4],
        vis_flag(0) | vis_flag(3) | vis_flag(7),
    );
    let empty_level = 87;
    let mut loader = FixtureLoader::with_pending(vec![LogicalLevel {
        id: empty_level,
        vis: [SOURCE, 0, 0, 0, 0, 0, 0, 0],
        rooms: vec![],
    }]);

    let vis = [TARGET, 89, 0, SECOND_TARGET, 0, 0, 0, empty_level];
    let warp = [12, -1, -1, -1, -1, -1, -1, -1];
    let graph = resolve_open_border_vis(&source, &[source], &vis, &warp, &mut loader).unwrap();

    assert_eq!(
        graph.slots,
        [
            VisSlotResult::Unsupported {
                destination: TARGET,
                reason: UnsupportedVis::ActualWarp { warp: 12 },
            },
            VisSlotResult::Inactive,
            VisSlotResult::Inactive,
            VisSlotResult::Unsupported {
                destination: SECOND_TARGET,
                reason: UnsupportedVis::UnavailableGeometry,
            },
            VisSlotResult::Inactive,
            VisSlotResult::Inactive,
            VisSlotResult::Inactive,
            VisSlotResult::ResolvedEmpty {
                destination: empty_level,
            },
        ]
    );
    assert_eq!(graph.near_rooms, [source.id]);
    assert_eq!(
        loader.events,
        [
            LoadEvent::Lookup(TARGET),
            LoadEvent::Lookup(SECOND_TARGET),
            LoadEvent::Lookup(empty_level),
            LoadEvent::Generate(empty_level),
        ]
    );
}

/// Pair the n-th outgoing Vis with the n-th reciprocal Vis. Link its first flagged room
/// regardless of distance. If that slot has no flagged room, use the first reciprocal slot that
/// does.
#[test]
fn warp_vis_links_the_paired_destination_warp_room() {
    let source = room(SOURCE, 0, [0, 0], [8, 8], vis_flag(0) | vis_flag(2));
    let first_back = room(TARGET, 0, [400, 400], [8, 8], vis_flag(1));
    let second_back = room(TARGET, 1, [900, 900], [8, 8], vis_flag(4));
    let target = |rooms: Vec<LogicalRoom>| LogicalLevel {
        id: TARGET,
        vis: [0, SOURCE, 0, 0, SOURCE, 0, 0, 0],
        rooms,
    };
    let vis = [TARGET, 0, TARGET, 0, 0, 0, 0, 0];
    let warp = [3, -1, 4, -1, -1, -1, -1, -1];

    let mut loader = FixtureLoader::with_pending(vec![target(vec![first_back, second_back])]);
    let graph = resolve_open_border_vis(&source, &[source], &vis, &warp, &mut loader).unwrap();
    assert_eq!(
        graph.slots[..3],
        [
            VisSlotResult::ResolvedMatches {
                destination: TARGET,
                reciprocal_slot: 1,
                appended: vec![first_back.id],
            },
            VisSlotResult::Inactive,
            VisSlotResult::ResolvedMatches {
                destination: TARGET,
                reciprocal_slot: 4,
                appended: vec![second_back.id],
            },
        ]
    );
    assert_eq!(graph.near_rooms, [source.id, first_back.id, second_back.id]);

    // No room carries the second reciprocal slot's flag: the second warp falls back to the first.
    let mut loader = FixtureLoader::with_pending(vec![target(vec![first_back])]);
    let graph = resolve_open_border_vis(&source, &[source], &vis, &warp, &mut loader).unwrap();
    assert_eq!(
        graph.slots[2],
        VisSlotResult::ResolvedMatches {
            destination: TARGET,
            reciprocal_slot: 1,
            appended: vec![first_back.id],
        }
    );
    assert_eq!(graph.near_rooms, [source.id, first_back.id, first_back.id]);
}

#[test]
fn destination_loader_error_is_returned() {
    let source = room(SOURCE, 0, [0, 0], [4, 4], vis_flag(2));
    let mut loader = FixtureLoader {
        missing_error: Some(TARGET),
        ..FixtureLoader::default()
    };

    let vis = [0, 0, TARGET, 0, 0, 0, 0, 0];
    let error =
        resolve_open_border_vis(&source, &[source], &vis, &OPEN_BORDERS, &mut loader).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(error.to_string(), "fixture lookup failed");
    assert_eq!(loader.events, [LoadEvent::Lookup(TARGET)]);
}
