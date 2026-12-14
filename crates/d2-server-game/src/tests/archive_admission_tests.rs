use std::num::NonZeroU32;

use crate::archive_admission::owner_ready_for_load_complete;
use crate::preset_resources::{
    archive_runtime::{ArchiveRoomRuntime, ArchiveRoomTopology, InstalledRoomSlab},
    room_graph::{LogicalRoom, OpenBorderVis, RoomId, VisSlotResult},
};
use crate::{
    admission_readiness::ControlledPlayer,
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    room_population::{ActiveRoom, LoadedAct, PopulationStep, populate_dirty_acts},
};

fn room(room: usize, x: i32) -> LogicalRoom {
    LogicalRoom {
        id: RoomId { level: 914, room },
        origin: [x, 0],
        size: [1, 1],
        flags: 0,
    }
}

fn links(ids: &[RoomId]) -> OpenBorderVis {
    OpenBorderVis {
        near_rooms: ids.to_vec(),
        slots: std::array::from_fn(|_| VisSlotResult::Inactive),
    }
}

fn node(room: LogicalRoom, near: &OpenBorderVis) -> ArchiveRoomTopology<'_> {
    ArchiveRoomTopology {
        room,
        near: Some(near),
    }
}

fn slab(room: LogicalRoom) -> InstalledRoomSlab<'static> {
    InstalledRoomSlab {
        id: room.id,
        origin: room.origin.map(|tile| tile * 5),
        size: [5, 5],
        cells: &[0; 25],
    }
}

fn row(room: LogicalRoom, initialized: bool) -> ActiveRoom<RoomId> {
    ActiveRoom {
        id: room.id,
        initialized,
        inactive_restore_processed: false,
    }
}

fn act(rooms: Vec<ActiveRoom<RoomId>>) -> LoadedAct<u8, RoomId> {
    LoadedAct {
        id: 2,
        dirty: true,
        rooms,
    }
}

fn player() -> ControlledPlayer {
    ControlledPlayer {
        owner: Peer {
            identity: PeerIdentity(7),
            connection: ConnectionId(41),
        },
        unit_id: NonZeroU32::new(503).unwrap(),
    }
}

// Observe the lookup boundary and the admission verdict independently.
fn sample(
    runtime: &ArchiveRoomRuntime<'_>,
    population: &LoadedAct<u8, RoomId>,
    current: Option<RoomId>,
    peer: Peer,
    resolved: Option<ControlledPlayer>,
) -> (bool, usize) {
    let mut lookups = 0;
    let ready = owner_ready_for_load_complete(peer, player(), current, runtime, population, || {
        lookups += 1;
        resolved
    });
    (ready, lookups)
}

#[test]
fn one_way_install_keeps_repeated_neighbors_pending_until_the_cached_list_refreshes() {
    let a = room(7, 0);
    let b = room(2, 1);
    let c = room(9, 2);
    let logical = [b.id, a.id, b.id];
    let a_links = links(&logical);
    let b_links = links(&[b.id]);
    let c_links = links(&[a.id]);
    let graph = [node(c, &c_links), node(b, &b_links), node(a, &a_links)];
    let mut runtime = ArchiveRoomRuntime::project(&graph, &[slab(a)]).unwrap();
    let mut population = act(vec![row(a, true)]);
    let owner = player();
    assert_eq!(runtime.neighbors(a.id), Some((&logical[..], &[a.id][..])));
    assert_eq!(
        sample(&runtime, &population, Some(a.id), owner.owner, Some(owner)),
        (false, 0)
    );

    runtime.install(&graph, slab(b)).unwrap();
    population.rooms.insert(0, row(b, true));
    assert_eq!(runtime.neighbors(b.id), Some((&[b.id][..], &[b.id][..])));
    assert_eq!(runtime.neighbors(a.id), Some((&logical[..], &[a.id][..])));
    assert_eq!(
        sample(&runtime, &population, Some(a.id), owner.owner, Some(owner)),
        (false, 0)
    );

    // Installing C visits A. Only now does A see both occurrences of B.
    runtime.install(&graph, slab(c)).unwrap();
    population.rooms.insert(0, row(c, false));
    assert_eq!(runtime.neighbors(a.id), Some((&logical[..], &logical[..])));
    assert_eq!(
        sample(&runtime, &population, Some(a.id), owner.owner, Some(owner)),
        (true, 1)
    );
}

#[test]
fn last_uninitialized_neighbor_holds_until_the_dirty_act_populates_it() {
    let a = room(3, 0);
    let b = room(6, 1);
    let a_links = links(&[a.id, a.id, b.id]);
    let b_links = links(&[a.id]);
    let graph = [node(a, &a_links), node(b, &b_links)];
    let mut runtime = ArchiveRoomRuntime::project(&graph, &[slab(a)]).unwrap();
    runtime.install(&graph, slab(b)).unwrap();
    let mut population = act(vec![row(b, false), row(a, true)]);
    // The inactive-restore marker cannot satisfy the population flag.
    population.rooms[0].inactive_restore_processed = true;
    let owner = player();
    assert_eq!(
        sample(&runtime, &population, Some(a.id), owner.owner, Some(owner)),
        (false, 0)
    );

    let mut steps = Vec::new();
    populate_dirty_acts(std::slice::from_mut(&mut population), |_, room, step| {
        if room.id == b.id {
            assert!(!room.initialized);
            steps.push(step);
        }
    });
    use PopulationStep::*;
    assert_eq!(
        steps,
        [
            TryWandering,
            SpawnPreparedEntrants,
            RestoreInactive,
            PopulateObjects,
            SpawnActors
        ]
    );
    assert!(population.rooms[0].initialized);
    assert_eq!(
        sample(&runtime, &population, Some(a.id), owner.owner, Some(owner)),
        (true, 1)
    );
}

#[test]
fn each_realized_id_requires_one_unambiguous_population_row() {
    let a = room(5, 0);
    let b = room(4, 1);
    let a_links = links(&[b.id, b.id]);
    let b_links = links(&[a.id]);
    let graph = [node(a, &a_links), node(b, &b_links)];
    let runtime = ArchiveRoomRuntime::project(&graph, &[slab(b), slab(a)]).unwrap();
    let owner = player();
    for (flags, outcome) in [
        (&[][..], (false, 0)),
        (&[true, true], (false, 0)),
        (&[true, false], (false, 0)),
        (&[false, true], (false, 0)),
        (&[true], (true, 1)),
    ] {
        let mut population = act(vec![row(a, true)]);
        population
            .rooms
            .extend(flags.iter().map(|&flag| row(b, flag)));
        assert_eq!(
            sample(&runtime, &population, Some(a.id), owner.owner, Some(owner)),
            outcome,
            "population flags {flags:?}"
        );
    }
}

#[test]
fn absent_and_uninstalled_current_rooms_hold_but_installed_empty_lists_allow_lookup() {
    let a = room(8, 0);
    let empty = links(&[]);
    let graph = [node(a, &empty)];
    let mut runtime = ArchiveRoomRuntime::project(&graph, &[]).unwrap();
    let mut population = act(vec![]);
    let owner = player();
    for current in [None, Some(a.id)] {
        assert_eq!(
            sample(&runtime, &population, current, owner.owner, Some(owner)),
            (false, 0)
        );
    }
    runtime.install(&graph, slab(a)).unwrap();
    population.rooms.push(row(a, false));
    assert_eq!(runtime.neighbors(a.id), Some((&[][..], &[][..])));
    assert_eq!(
        sample(&runtime, &population, Some(a.id), owner.owner, Some(owner)),
        (true, 1)
    );
    runtime.remove(a.id).unwrap();
    population.rooms.clear();
    assert_eq!(
        sample(&runtime, &population, Some(a.id), owner.owner, Some(owner)),
        (false, 0)
    );
}

#[test]
fn peer_assignment_precedes_lookup_and_live_resolution_requires_the_exact_owner_and_unit() {
    let a = room(1, 0);
    let near = links(&[a.id]);
    let graph = [node(a, &near)];
    let runtime = ArchiveRoomRuntime::project(&graph, &[slab(a)]).unwrap();
    let population = act(vec![row(a, true)]);
    let owner = player();
    let replacement = Peer {
        connection: ConnectionId(42),
        ..owner.owner
    };
    let other_identity = Peer {
        identity: PeerIdentity(8),
        ..owner.owner
    };
    for peer in [replacement, other_identity] {
        assert_eq!(
            sample(&runtime, &population, Some(a.id), peer, Some(owner)),
            (false, 0)
        );
    }

    for (resolved, ready) in [
        (None, false),
        (
            Some(ControlledPlayer {
                owner: replacement,
                ..owner
            }),
            false,
        ),
        (
            Some(ControlledPlayer {
                owner: other_identity,
                ..owner
            }),
            false,
        ),
        (
            Some(ControlledPlayer {
                unit_id: NonZeroU32::new(504).unwrap(),
                ..owner
            }),
            false,
        ),
        (Some(owner), true),
    ] {
        assert_eq!(
            sample(&runtime, &population, Some(a.id), owner.owner, resolved),
            (ready, 1)
        );
    }
}
