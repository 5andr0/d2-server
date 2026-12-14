use std::io;

use crate::preset_resources::{
    archive_runtime::{ArchiveRoomRuntime, ArchiveRoomTopology, InstalledRoomSlab},
    room_graph::{LogicalRoom, OpenBorderVis, RoomId, UnsupportedVis, VisSlotResult},
};

const CLEAR: [u16; 25] = [0; 25];
const BLOCKED: [u16; 25] = [1; 25];

fn room(index: usize, tile_x: i32) -> LogicalRoom {
    LogicalRoom {
        id: RoomId {
            level: 901,
            room: index,
        },
        origin: [tile_x, 0],
        size: [1, 1],
        flags: 0,
    }
}

fn near(ids: &[RoomId]) -> OpenBorderVis {
    OpenBorderVis {
        near_rooms: ids.to_vec(),
        slots: std::array::from_fn(|_| VisSlotResult::Inactive),
    }
}

fn topology(room: LogicalRoom, near: Option<&OpenBorderVis>) -> ArchiveRoomTopology<'_> {
    ArchiveRoomTopology { room, near }
}

fn slab(room: LogicalRoom, cells: &[u16]) -> InstalledRoomSlab<'_> {
    InstalledRoomSlab {
        id: room.id,
        origin: room.origin.map(|tile| tile * 5),
        size: room.size.map(|tiles| tiles * 5),
        cells,
    }
}

fn view(runtime: &ArchiveRoomRuntime<'_>, id: RoomId, logical: &[RoomId], realized: &[RoomId]) {
    assert_eq!(runtime.neighbors(id), Some((logical, realized)));
}

#[test]
fn cold_marker_uses_its_installed_slab_with_a_dormant_neighbor() {
    let a = room(0, -2);
    let b = room(1, -1);
    let links = near(&[b.id, a.id]);
    let graph = [topology(b, None), topology(a, Some(&links))];
    let runtime = ArchiveRoomRuntime::project(&graph, &[slab(a, &CLEAR)]).unwrap();
    view(&runtime, a.id, &[b.id, a.id], &[a.id]);
    assert!(runtime.neighbors(b.id).is_none());
    let placed = runtime.place(a.id, [-2, 0]).unwrap();
    assert_eq!((placed.room, placed.subtile), (a.id, [-7, 3]));
    assert!(runtime.place(b.id, b.origin).is_err());
    assert!(runtime.place(a.id, b.origin).is_err());
}

#[test]
fn installation_prefix_compacts_holes_and_preserves_every_self_and_duplicate() {
    let a = room(0, 0);
    let b = room(1, 1);
    let c = room(2, 2);
    let a_ids = [c.id, a.id, b.id, c.id, a.id, b.id];
    let a_near = near(&a_ids);
    let b_near = near(&[a.id]);
    let c_near = near(&[a.id, c.id]);
    let graph = [
        topology(b, Some(&b_near)),
        topology(c, Some(&c_near)),
        topology(a, Some(&a_near)),
    ];
    let order = [slab(a, &CLEAR), slab(c, &CLEAR), slab(b, &CLEAR)];

    let cold = ArchiveRoomRuntime::project(&graph, &order[..1]).unwrap();
    view(&cold, a.id, &a_ids, &[a.id, a.id]);

    let two = ArchiveRoomRuntime::project(&graph, &order[..2]).unwrap();
    view(&two, a.id, &a_ids, &[c.id, a.id, c.id, a.id]);
    view(&two, c.id, &[a.id, c.id], &[a.id, c.id]);

    let three = ArchiveRoomRuntime::project(&graph, &order).unwrap();
    view(&three, a.id, &a_ids, &a_ids);
    view(&three, b.id, &[a.id], &[a.id]);
}

#[test]
fn one_way_link_depends_on_install_order_until_a_listed_room_refreshes_it() {
    let a = room(0, 0);
    let b = room(1, 1);
    let c = room(2, 2);
    let ids = [b.id, c.id, a.id];
    let a_near = near(&ids);
    let b_near = near(&[]);
    let c_near = near(&[a.id]);
    let graph = [
        topology(a, Some(&a_near)),
        topology(b, Some(&b_near)),
        topology(c, Some(&c_near)),
    ];
    let ab = [slab(a, &CLEAR), slab(b, &CLEAR)];
    let forward = ArchiveRoomRuntime::project(&graph, &ab).unwrap();
    view(&forward, a.id, &ids, &[a.id]);
    view(&forward, b.id, &[], &[]);

    let reverse = ArchiveRoomRuntime::project(&graph, &[ab[1], ab[0]]).unwrap();
    view(&reverse, a.id, &ids, &[b.id, a.id]);
    view(&reverse, b.id, &[], &[]);

    // C requests a refresh of A. A sees both B and C in A's original order.
    let later = ArchiveRoomRuntime::project(&graph, &[ab[0], ab[1], slab(c, &CLEAR)]).unwrap();
    view(&later, a.id, &ids, &ids);
    view(&later, c.id, &[a.id], &[a.id]);
}

#[test]
fn a_refreshed_neighbor_does_not_refresh_its_own_neighbors() {
    let a = room(0, 0);
    let b = room(1, 1);
    let c = room(2, 2);
    let a_near = near(&[b.id, c.id]);
    let b_near = near(&[a.id, c.id]);
    let c_near = near(&[b.id]);
    let graph = [
        topology(a, Some(&a_near)),
        topology(b, Some(&b_near)),
        topology(c, Some(&c_near)),
    ];
    let order = [slab(a, &CLEAR), slab(b, &CLEAR), slab(c, &CLEAR)];
    let runtime = ArchiveRoomRuntime::project(&graph, &order).unwrap();
    view(&runtime, c.id, &[b.id], &[b.id]);
    view(&runtime, b.id, &[a.id, c.id], &[a.id, c.id]);
    view(&runtime, a.id, &[b.id, c.id], &[b.id]);
}

#[test]
fn a_resolved_empty_slot_allows_installation_but_pending_and_unsupported_slots_do_not() {
    let a = LogicalRoom {
        flags: 0x800,
        ..room(0, 0)
    };
    let installed = [slab(a, &CLEAR)];
    let mut links = near(&[a.id]);
    links.slots[7] = VisSlotResult::ResolvedEmpty { destination: 902 };
    let graph = [topology(a, Some(&links))];
    let runtime = ArchiveRoomRuntime::project(&graph, &installed).unwrap();
    view(&runtime, a.id, &[a.id], &[a.id]);

    assert!(ArchiveRoomRuntime::project(&[topology(a, None)], &installed).is_err());
    for slot in [
        VisSlotResult::Inactive,
        VisSlotResult::Unsupported {
            destination: 902,
            reason: UnsupportedVis::UnavailableGeometry,
        },
        VisSlotResult::Unsupported {
            destination: 902,
            reason: UnsupportedVis::ActualWarp { warp: 3 },
        },
    ] {
        links.slots[7] = slot;
        assert!(ArchiveRoomRuntime::project(&[topology(a, Some(&links))], &installed).is_err());
    }
}

#[test]
fn installation_checks_grid_bounds_cell_count_and_room_identity() {
    let a = room(0, -2);
    let b = room(1, -1);
    let links = near(&[a.id]);
    let graph = [topology(a, Some(&links))];
    let good = slab(a, &CLEAR);
    for (case, bad) in [
        (
            "short",
            InstalledRoomSlab {
                cells: &CLEAR[..24],
                ..good
            },
        ),
        (
            "long",
            InstalledRoomSlab {
                cells: &[0; 26],
                ..good
            },
        ),
        (
            "origin",
            InstalledRoomSlab {
                origin: [-2, 0],
                ..good
            },
        ),
        (
            "same area, wrong shape",
            InstalledRoomSlab {
                size: [25, 1],
                ..good
            },
        ),
        ("unknown slab", slab(b, &CLEAR)),
    ] {
        assert!(
            ArchiveRoomRuntime::project(&graph, &[bad]).is_err(),
            "{case}"
        );
    }
    assert!(ArchiveRoomRuntime::project(&graph, &[good, good]).is_err());
    let duplicate = [topology(a, Some(&links)), topology(a, Some(&links))];
    assert!(ArchiveRoomRuntime::project(&duplicate, &[good]).is_err());
    let dangling = near(&[a.id, b.id]);
    assert!(ArchiveRoomRuntime::project(&[topology(a, Some(&dangling))], &[good]).is_err());
    for invalid in [
        LogicalRoom { size: [0, 1], ..a },
        LogicalRoom {
            origin: [i32::MAX / 5, 0],
            ..a
        },
    ] {
        let graph = [topology(invalid, Some(&links))];
        let installed = [slab(
            invalid,
            if invalid.size[0] == 0 { &[] } else { &CLEAR },
        )];
        assert!(ArchiveRoomRuntime::project(&graph, &installed).is_err());
    }
}

#[test]
fn collision_winner_must_resolve_from_the_original_marker_room() {
    // Each tile owns five columns. The two left rooms are fully blocked.
    // In the right room x=10 still touches blocked x=9. The first clear
    // center nearest the marker (3,3) is therefore (11,3).
    let a = room(0, 0);
    let b = room(1, 1);
    let c = room(2, 2);
    let chain = near(&[a.id, b.id]);
    let direct = near(&[a.id, b.id, c.id]);
    let b_near = near(&[a.id, b.id, c.id]);
    let c_near = near(&[b.id, c.id]);
    let order = [slab(c, &CLEAR), slab(b, &BLOCKED), slab(a, &BLOCKED)];
    for (anchor_near, can_resolve) in [(&direct, true), (&chain, false)] {
        let graph = [
            topology(a, Some(anchor_near)),
            topology(b, Some(&b_near)),
            topology(c, Some(&c_near)),
        ];
        let runtime = ArchiveRoomRuntime::project(&graph, &order).unwrap();
        let control = runtime.place(b.id, b.origin).unwrap();
        assert_eq!((control.room, control.subtile), (c.id, [11, 3]));
        let result = runtime.place(a.id, a.origin);
        if can_resolve {
            let placed = result.unwrap();
            assert_eq!((placed.room, placed.subtile), (c.id, [11, 3]));
        } else {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
        }
    }
}

#[test]
fn original_marker_order_selects_the_final_owner_of_overlapping_slabs() {
    let a = room(0, 0);
    let b = room(1, 1);
    let c = room(2, 2);
    let d = room(3, 2);
    // A sees both overlapping rooms, D first. The moving search cursor
    // enters B before reaching either overlap. From B, only C is visible.
    let a_near = near(&[a.id, b.id, d.id, c.id]);
    let b_near = near(&[a.id, b.id, c.id]);
    let c_near = near(&[b.id, c.id]);
    let d_near = near(&[d.id]);
    let graph = [
        topology(a, Some(&a_near)),
        topology(b, Some(&b_near)),
        topology(c, Some(&c_near)),
        topology(d, Some(&d_near)),
    ];
    let order = [
        slab(d, &BLOCKED),
        slab(c, &CLEAR),
        slab(b, &BLOCKED),
        slab(a, &BLOCKED),
    ];
    let runtime = ArchiveRoomRuntime::project(&graph, &order).unwrap();
    let placed = runtime.place(a.id, a.origin).unwrap();
    assert_eq!((placed.room, placed.subtile), (d.id, [11, 3]));
}

#[test]
fn matching_vis_keeps_rooms_with_the_same_ordinal_in_different_levels_distinct() {
    let a = LogicalRoom {
        flags: 0x10,
        ..room(0, 0)
    };
    let b = LogicalRoom {
        id: RoomId {
            level: 902,
            room: 0,
        },
        flags: 0x20,
        ..room(0, 1)
    };
    let mut a_near = near(&[a.id, b.id]);
    a_near.slots[0] = VisSlotResult::ResolvedMatches {
        destination: b.id.level,
        reciprocal_slot: 1,
        appended: vec![b.id],
    };
    let mut b_near = near(&[a.id, b.id]);
    b_near.slots[1] = VisSlotResult::ResolvedMatches {
        destination: a.id.level,
        reciprocal_slot: 0,
        appended: vec![a.id],
    };
    let graph = [topology(a, Some(&a_near)), topology(b, Some(&b_near))];
    let order = [slab(a, &BLOCKED), slab(b, &CLEAR)];
    let cold = ArchiveRoomRuntime::project(&graph, &order[..1]).unwrap();
    assert_eq!(
        cold.place(a.id, a.origin).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    let joined = ArchiveRoomRuntime::project(&graph, &order).unwrap();
    view(&joined, a.id, &[a.id, b.id], &[a.id, b.id]);
    let placed = joined.place(a.id, a.origin).unwrap();
    assert_eq!((placed.room, placed.subtile), (b.id, [6, 3]));
}
