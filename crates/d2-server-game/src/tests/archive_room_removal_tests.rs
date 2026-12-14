use crate::preset_resources::{
    archive_runtime::{
        ArchiveRoomRuntime, ArchiveRoomTopology, InstalledRoomSlab, RemoveRoomError,
    },
    room_graph::{LogicalRoom, OpenBorderVis, RoomId, VisSlotResult},
};

const CLEAR: [u16; 25] = [0; 25];
const BLOCKED: [u16; 25] = [1; 25];

fn room(index: usize, x: i32) -> LogicalRoom {
    LogicalRoom {
        id: RoomId {
            level: 904,
            room: index,
        },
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

fn slab(room: LogicalRoom, cells: &[u16]) -> InstalledRoomSlab<'_> {
    InstalledRoomSlab {
        id: room.id,
        origin: [room.origin[0] * 5, 0],
        size: [5, 5],
        cells,
    }
}

fn project<'a>(
    graph: &[(LogicalRoom, &'a OpenBorderVis)],
    installed: &[InstalledRoomSlab<'a>],
) -> ArchiveRoomRuntime<'a> {
    let topology: Vec<_> = graph
        .iter()
        .map(|&(room, near)| ArchiveRoomTopology {
            room,
            near: Some(near),
        })
        .collect();
    ArchiveRoomRuntime::project(&topology, installed).unwrap()
}

fn check(
    runtime: &ArchiveRoomRuntime<'_>,
    room: LogicalRoom,
    logical: &[RoomId],
    cached: &[RoomId],
) {
    assert_eq!(runtime.neighbors(room.id), Some((logical, cached)));
}

#[test]
fn duplicate_visits_swap_the_first_match_and_the_next_removal_uses_that_order() {
    let [retiring, anchor, next, c, d, e] = [
        room(0, -2),
        room(1, 0),
        room(2, 1),
        room(3, 2),
        room(4, 3),
        room(5, 4),
    ];
    let anchor_ids = [retiring.id, next.id, retiring.id, c.id, d.id, e.id];
    let visits = [anchor.id, retiring.id, anchor.id, anchor.id, retiring.id];
    let anchor_near = links(&anchor_ids);
    let retiring_near = links(&visits);
    let next_near = links(&[anchor.id]);
    let empty = links(&[]);
    let graph = [
        (anchor, &anchor_near),
        (retiring, &retiring_near),
        (next, &next_near),
        (c, &empty),
        (d, &empty),
        (e, &empty),
    ];
    let cells = [7u16; 25];
    let original = slab(retiring, &cells);
    let installed = [
        original,
        slab(c, &CLEAR),
        slab(d, &CLEAR),
        slab(e, &CLEAR),
        slab(next, &CLEAR),
        slab(anchor, &CLEAR),
    ];
    let mut runtime = project(&graph, &installed);
    check(&runtime, anchor, &anchor_ids, &anchor_ids);
    check(&runtime, retiring, &visits, &visits);

    let returned = runtime.remove(retiring.id).unwrap();
    assert_eq!(
        (returned.id, returned.origin, returned.size),
        (original.id, [-10, 0], [5, 5])
    );
    assert!(std::ptr::eq(returned.cells, original.cells));
    assert_eq!(runtime.neighbors(retiring.id), None);
    assert_eq!(
        runtime.remove(retiring.id).unwrap_err(),
        RemoveRoomError::NotInstalled(retiring.id)
    );
    // The first tail is E, the second is D; a stable erase would leave [next, C, D, E].
    check(&runtime, anchor, &anchor_ids, &[e.id, next.id, d.id, c.id]);
    runtime.remove(next.id).unwrap();
    check(&runtime, anchor, &anchor_ids, &[e.id, c.id, d.id]);
    assert_eq!(runtime.neighbors(next.id), None);
    // Anchor now retires with two missing IDs still present in its logical list.
    runtime.remove(anchor.id).unwrap();
    assert_eq!(runtime.neighbors(anchor.id), None);
    for survivor in [c, d, e] {
        check(&runtime, survivor, &[], &[]);
    }
}

#[test]
fn insufficient_visits_report_the_first_installed_offender_without_mutation() {
    let peel = room(0, -1);
    let good = room(1, 0);
    let first = room(9, 1);
    let retiring = room(3, 2);
    let last = room(2, 3);
    let empty = links(&[]);
    let good_ids = [retiring.id, good.id];
    let first_ids = [retiring.id, first.id, retiring.id, retiring.id];
    let last_ids = [retiring.id, retiring.id, retiring.id];
    let visits = [good.id, first.id];
    let good_near = links(&good_ids);
    let first_near = links(&first_ids);
    let last_near = links(&last_ids);
    let retiring_near = links(&visits);
    let graph = [
        (last, &last_near),
        (retiring, &retiring_near),
        (peel, &empty),
        (first, &first_near),
        (good, &good_near),
    ];
    let installed = [peel, good, first, retiring, last].map(|r| slab(r, &CLEAR));
    let mut runtime = project(&graph, &installed);
    runtime.remove(peel.id).unwrap();

    // Last has a larger deficit and a lower ID. First still precedes it after Peel leaves.
    assert_eq!(
        runtime.remove(retiring.id).unwrap_err(),
        RemoveRoomError::WouldLeaveActiveReference {
            retiring: retiring.id,
            neighbor: first.id,
            remaining: 2
        }
    );
    for (r, ids) in [
        (good, &good_ids[..]),
        (first, &first_ids[..]),
        (retiring, &visits[..]),
        (last, &last_ids[..]),
    ] {
        check(&runtime, r, ids, ids);
        let placed = runtime.place(r.id, r.origin).unwrap();
        assert_eq!(
            (placed.room, placed.subtile),
            (r.id, [r.origin[0] * 5 + 3, 3])
        );
    }
    assert_eq!(runtime.neighbors(peel.id), None);
}

#[test]
fn a_one_way_inbound_link_prevents_removal_only_when_cached() {
    let anchor = room(0, 0);
    let retiring = room(1, 1);
    let ids = [retiring.id, anchor.id];
    let near = links(&ids);
    let empty = links(&[]);
    let graph = [(anchor, &near), (retiring, &empty)];
    let anchor_slab = slab(anchor, &BLOCKED);
    let retiring_slab = slab(retiring, &CLEAR);

    let mut realized = project(&graph, &[retiring_slab, anchor_slab]);
    assert_eq!(
        realized.remove(retiring.id).unwrap_err(),
        RemoveRoomError::WouldLeaveActiveReference {
            retiring: retiring.id,
            neighbor: anchor.id,
            remaining: 1
        }
    );
    check(&realized, anchor, &ids, &ids);
    check(&realized, retiring, &[], &[]);
    let placed = realized.place(anchor.id, anchor.origin).unwrap();
    assert_eq!((placed.room, placed.subtile), (retiring.id, [6, 3]));

    let mut stale = project(&graph, &[anchor_slab, retiring_slab]);
    check(&stale, anchor, &ids, &[anchor.id]);
    stale.remove(retiring.id).unwrap();
    check(&stale, anchor, &ids, &[anchor.id]);
    assert_eq!(stale.neighbors(retiring.id), None);
    assert_eq!(
        stale.place(anchor.id, anchor.origin).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test]
fn swapping_the_marker_prefix_changes_the_final_owner_of_an_overlapping_subtile() {
    let anchor = room(0, 0);
    let bridge = room(1, 1);
    let open = room(2, 2);
    let overlap = room(3, 2);
    let retiring = room(4, -7);
    let ids = [anchor.id, bridge.id, retiring.id, overlap.id, open.id];
    let anchor_near = links(&ids);
    let bridge_near = links(&[anchor.id, bridge.id, open.id]);
    let open_near = links(&[bridge.id, open.id]);
    let overlap_near = links(&[overlap.id]);
    let retiring_near = links(&[anchor.id]);
    let graph = [
        (anchor, &anchor_near),
        (bridge, &bridge_near),
        (open, &open_near),
        (overlap, &overlap_near),
        (retiring, &retiring_near),
    ];
    let installed = [
        slab(retiring, &BLOCKED),
        slab(overlap, &BLOCKED),
        slab(open, &CLEAR),
        slab(bridge, &BLOCKED),
        slab(anchor, &BLOCKED),
    ];
    let mut runtime = project(&graph, &installed);
    check(&runtime, anchor, &ids, &ids);
    let before = runtime.place(anchor.id, anchor.origin).unwrap();
    assert_eq!((before.room, before.subtile), (overlap.id, [11, 3]));

    runtime.remove(retiring.id).unwrap();
    check(
        &runtime,
        anchor,
        &ids,
        &[anchor.id, bridge.id, open.id, overlap.id],
    );
    // The bridge still reaches the open slab. The final lookup starts at the marker.
    let after = runtime.place(anchor.id, anchor.origin).unwrap();
    assert_eq!((after.room, after.subtile), (open.id, [11, 3]));
}
