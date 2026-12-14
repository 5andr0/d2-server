use std::io::{self, ErrorKind};

use crate::{
    preset_resources::{
        archive_runtime::{ArchiveRoomRuntime, ArchiveRoomTopology, InstalledRoomSlab},
        outdoor_grid::{self, OutdoorCell, OutdoorGrid},
        room_graph::{
            DestinationLoader, LogicalLevel, LogicalRoom, OpenBorderVis, RoomId, UnsupportedVis,
            VisSlotResult, resolve_open_border_vis,
        },
    },
    seed::Seed,
};

const CLEAR: [u16; 25] = [0; 25];
const BLOCKED: [u16; 25] = [1; 25];

fn room(index: usize, x: i32) -> LogicalRoom {
    LogicalRoom {
        id: RoomId {
            level: 905,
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

fn descriptor(room: LogicalRoom, near: Option<&OpenBorderVis>) -> ArchiveRoomTopology<'_> {
    ArchiveRoomTopology { room, near }
}

fn slab(room: LogicalRoom, cells: &[u16]) -> InstalledRoomSlab<'_> {
    InstalledRoomSlab {
        id: room.id,
        origin: room.origin.map(|n| n * 5),
        size: room.size.map(|n| n * 5),
        cells,
    }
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
fn resolving_a_dormant_seam_allows_placement_from_the_original_cold_anchor() {
    let a = room(8, -1);
    let b = room(3, 0);
    let ab = [a.id, b.id];
    let a_near = links(&ab);
    let b_near = links(&[b.id, a.id]);
    let cold = [descriptor(a, Some(&a_near)), descriptor(b, None)];
    let ready = [descriptor(b, Some(&b_near)), descriptor(a, Some(&a_near))];
    let mut runtime = ArchiveRoomRuntime::project(&cold, &[slab(a, &BLOCKED)]).unwrap();
    check(&runtime, a, &ab, &[a.id]);
    assert!(runtime.neighbors(b.id).is_none());
    assert_eq!(
        runtime.place(a.id, a.origin).unwrap_err().kind(),
        ErrorKind::NotFound
    );

    runtime.install(&ready, slab(b, &CLEAR)).unwrap();
    check(&runtime, a, &ab, &ab);
    check(&runtime, b, &[b.id, a.id], &[b.id, a.id]);
    let found = runtime.place(a.id, a.origin).unwrap();
    assert_eq!((found.room, found.subtile), (b.id, [1, 3]));
}

#[test]
fn progressive_and_historical_prefixes_keep_directed_and_repeated_visit_order() {
    let [a, b, c] = [room(5, 0), room(1, 1), room(4, 2)];
    let a_ids = [c.id, a.id, b.id, c.id, a.id, b.id];
    let c_ids = [a.id, c.id, a.id];
    let a_near = links(&a_ids);
    let b_near = links(&[b.id]);
    let c_near = links(&c_ids);
    let graph = [
        descriptor(c, Some(&c_near)),
        descriptor(b, Some(&b_near)),
        descriptor(a, Some(&a_near)),
    ];
    let order = [slab(a, &BLOCKED), slab(b, &CLEAR), slab(c, &CLEAR)];
    let mut live = ArchiveRoomRuntime::project(&graph, &[]).unwrap();

    for (i, &next) in order.iter().enumerate() {
        live.install(&graph, next).unwrap();
        let historical = ArchiveRoomRuntime::project(&graph, &order[..=i]).unwrap();
        for runtime in [&live, &historical] {
            if i < 2 {
                // B lists only itself. Installing B cannot refresh A.
                check(runtime, a, &a_ids, &[a.id, a.id]);
                assert!(runtime.neighbors(c.id).is_none());
                assert_eq!(
                    runtime.place(a.id, a.origin).unwrap_err().kind(),
                    ErrorKind::NotFound
                );
            } else {
                check(runtime, a, &a_ids, &a_ids);
                check(runtime, c, &c_ids, &c_ids);
                let found = runtime.place(a.id, a.origin).unwrap();
                assert_eq!((found.room, found.subtile), (b.id, [6, 3]));
            }
            if i == 0 {
                assert!(runtime.neighbors(b.id).is_none());
            } else {
                check(runtime, b, &[b.id], &[b.id]);
            }
        }
    }

    live.remove(c.id).unwrap();
    check(&live, a, &a_ids, &[b.id, a.id, b.id, a.id]);
    live.install(&graph, order[2]).unwrap();
    check(&live, a, &a_ids, &a_ids);
    check(&live, c, &c_ids, &c_ids);
}

#[test]
fn rejected_installs_preserve_the_cold_view_and_allow_a_corrected_retry() {
    let a = room(0, 0);
    let b = LogicalRoom {
        flags: 0x10,
        ..room(1, 1)
    };
    let a_ids = [b.id, a.id];
    let a_near = links(&a_ids);
    let mut good = links(&[a.id, b.id]);
    good.slots[0] = VisSlotResult::ResolvedEmpty { destination: 906 };
    let mut unsupported = links(&[b.id, a.id]);
    unsupported.slots[0] = VisSlotResult::Unsupported {
        destination: 906,
        reason: UnsupportedVis::ActualWarp { warp: 7 },
    };
    let mut alternate = links(&[b.id, a.id]);
    alternate.slots[0] = VisSlotResult::ResolvedEmpty { destination: 906 };
    let valid = slab(b, &CLEAR);
    let cold = [descriptor(a, Some(&a_near)), descriptor(b, None)];
    let mut live = ArchiveRoomRuntime::project(&cold, &[slab(a, &BLOCKED)]).unwrap();
    for (near, attempted, kind) in [
        (None, valid, ErrorKind::Unsupported),
        (Some(&unsupported), valid, ErrorKind::Unsupported),
        (
            Some(&alternate),
            InstalledRoomSlab {
                cells: &CLEAR[..24],
                ..valid
            },
            ErrorKind::InvalidData,
        ),
        (
            Some(&alternate),
            InstalledRoomSlab {
                origin: [6, 0],
                ..valid
            },
            ErrorKind::InvalidData,
        ),
        (Some(&alternate), slab(a, &CLEAR), ErrorKind::InvalidData),
    ] {
        let graph = [descriptor(a, Some(&a_near)), descriptor(b, near)];
        assert_eq!(live.install(&graph, attempted).unwrap_err().kind(), kind);
        check(&live, a, &a_ids, &[a.id]);
        assert!(live.neighbors(b.id).is_none());
        assert_eq!(
            live.place(a.id, a.origin).unwrap_err().kind(),
            ErrorKind::NotFound
        );
    }
    let ready = [descriptor(a, Some(&a_near)), descriptor(b, Some(&good))];
    live.install(&ready, valid).unwrap();
    check(&live, a, &a_ids, &a_ids);
    check(&live, b, &[a.id, b.id], &[a.id, b.id]);
    let found = live.place(a.id, a.origin).unwrap();
    assert_eq!((found.room, found.subtile), (b.id, [6, 3]));
}

#[test]
fn a_retired_identity_rejects_changed_geometry_and_reordered_links_before_reinstall() {
    let a = room(2, 0);
    let b = room(7, 1);
    let ids = [b.id, a.id];
    let a_near = links(&ids);
    let b_near = links(&ids);
    let other_order = links(&[a.id, b.id]);
    let graph = [descriptor(a, Some(&a_near)), descriptor(b, Some(&b_near))];
    let mut live =
        ArchiveRoomRuntime::project(&graph, &[slab(a, &BLOCKED), slab(b, &CLEAR)]).unwrap();
    live.remove(b.id).unwrap();
    for (proposed, near) in [
        (
            LogicalRoom {
                origin: [2, 0],
                ..b
            },
            &b_near,
        ),
        (b, &other_order),
    ] {
        let changed = [
            descriptor(a, Some(&a_near)),
            descriptor(proposed, Some(near)),
        ];
        assert!(live.install(&changed, slab(proposed, &CLEAR)).is_err());
        check(&live, a, &ids, &[a.id]);
        assert!(live.neighbors(b.id).is_none());
    }
    live.install(&graph, slab(b, &CLEAR)).unwrap();
    check(&live, a, &ids, &ids);
    check(&live, b, &ids, &ids);
}

fn outdoor_level(level: i32, x: i32, destination: i32) -> LogicalLevel {
    let cell = OutdoorCell {
        link_flags: 0x10,
        outdoor_flags: 0,
        misc_flags: 0,
        preset: None,
    };
    let grid = OutdoorGrid {
        level_id: level,
        origin: [x, 0],
        size: [8, 8],
        level_flags: 0,
        preset_open_vis_flags: 0,
        outdoor_dt1_mask: 0,
        substitutions: &[],
        cells: &[cell],
    };
    let plan = outdoor_grid::plan(&grid, Seed::from_words(17, 29)).unwrap();
    let rooms = plan
        .rooms
        .into_iter()
        .map(|r| LogicalRoom {
            id: RoomId {
                level: r.level_id,
                room: r.allocation_index,
            },
            origin: r.origin,
            size: r.size,
            flags: r.flags,
        })
        .collect();
    LogicalLevel {
        id: level,
        vis: [destination, 0, 0, 0, 0, 0, 0, 0],
        rooms,
    }
}

struct GeneratedLevel<'a>(&'a LogicalLevel);

impl DestinationLoader for GeneratedLevel<'_> {
    fn load_or_generate(&mut self, id: i32) -> io::Result<Option<&LogicalLevel>> {
        assert_eq!(id, self.0.id);
        Ok(Some(self.0))
    }
}

#[test]
fn reinstall_on_a_generated_open_border_uses_the_caller_supplied_current_slab() {
    let left = outdoor_level(907, 0, 908);
    let right = outdoor_level(908, 8, 907);
    let [a] = left.rooms[..] else {
        panic!("expected one left room")
    };
    let [b] = right.rooms[..] else {
        panic!("expected one right room")
    };
    let a_near =
        resolve_open_border_vis(&a, &[a], &left.vis, &[-1; 8], &mut GeneratedLevel(&right))
            .unwrap();
    let b_near =
        resolve_open_border_vis(&b, &[b], &right.vis, &[-1; 8], &mut GeneratedLevel(&left))
            .unwrap();
    let ids = [a.id, b.id];
    assert_eq!(a_near.near_rooms, ids);
    assert_eq!(b_near.near_rooms, ids);
    let graph = [descriptor(a, Some(&a_near)), descriptor(b, Some(&b_near))];
    let blocked = [1; 1600];
    let clear = [0; 1600];
    let mut replacement = [1; 1600];
    // Single clear player cross centered at world subtile (45, 3) in the right room.
    for (x, y) in [(5, 3), (4, 3), (6, 3), (5, 2), (5, 4)] {
        replacement[y * 40 + x] = 0;
    }
    let mut live = ArchiveRoomRuntime::project(&graph, &[slab(a, &blocked)]).unwrap();
    live.install(&graph, slab(b, &clear)).unwrap();
    let old = live.place(a.id, [7, 0]).unwrap();
    assert_eq!((old.room, old.subtile), (b.id, [41, 3]));
    assert!(std::ptr::eq(live.remove(b.id).unwrap().cells, &clear[..]));
    check(&live, a, &ids, &[a.id]);
    assert!(live.neighbors(b.id).is_none());
    assert_eq!(
        live.place(a.id, [7, 0]).unwrap_err().kind(),
        ErrorKind::NotFound
    );

    live.install(&graph, slab(b, &replacement)).unwrap();
    check(&live, a, &ids, &ids);
    check(&live, b, &ids, &ids);
    let current = live.place(a.id, [7, 0]).unwrap();
    assert_eq!((current.room, current.subtile), (b.id, [45, 3]));
    assert!(std::ptr::eq(
        live.remove(b.id).unwrap().cells,
        &replacement[..]
    ));
}
