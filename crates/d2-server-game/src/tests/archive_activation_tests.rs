use std::collections::HashMap;

use crate::preset_resources::{
    archive_activation::{
        ActivationState,
        ActivationStep::{self, *},
        ActivationWalk, Realization,
    },
    archive_runtime::{ArchiveRoomRuntime, ArchiveRoomTopology, InstalledRoomSlab},
    room_graph::{LogicalRoom, OpenBorderVis, RoomId, UnsupportedVis, VisSlotResult},
};

const CLEAR: [u16; 25] = [0; 25];
const BLOCKED: [u16; 25] = [1; 25];

fn room(index: usize, x: i32) -> LogicalRoom {
    LogicalRoom {
        id: RoomId {
            level: 912,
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

fn node(room: LogicalRoom, near: Option<&OpenBorderVis>) -> ArchiveRoomTopology<'_> {
    ArchiveRoomTopology { room, near }
}

fn slab(room: LogicalRoom, cells: &[u16]) -> InstalledRoomSlab<'_> {
    InstalledRoomSlab {
        id: room.id,
        origin: room.origin.map(|v| v * 5),
        size: [5, 5],
        cells,
    }
}

fn cold() -> ActivationState {
    ActivationState {
        status: 4,
        refs: [0; 4],
        preset_type: 1,
        tile_data: true,
        monster_presets: false,
        initialized: false,
    }
}

fn visit(room: LogicalRoom, depth: u8, dispatched: bool, before: u8, after: u8) -> ActivationStep {
    Visit {
        room: room.id,
        depth,
        dispatched,
        before,
        after,
    }
}

#[test]
fn postorder_counts_every_duplicate_and_preserves_a_one_way_installed_prefix() {
    let a = room(8, 0);
    let b = room(3, 1);
    let a_ids = [a.id, b.id, b.id];
    let a_near = links(&a_ids);
    let b_near = links(&[b.id]);
    let graph = [node(b, Some(&b_near)), node(a, Some(&a_near))];
    let start = ActivationState {
        initialized: true,
        ..cold()
    };
    let mut states = HashMap::from([(a.id, start), (b.id, cold())]);
    let mut runtime = ArchiveRoomRuntime::project(&graph, &[slab(a, &CLEAR)]).unwrap();
    let owner = runtime.place(a.id, a.origin).unwrap();
    assert_eq!(owner.room, a.id);
    let mut walk = ActivationWalk::new(&mut runtime, owner, &graph, &mut states).unwrap();

    // A=[A,B,B], B=[B]. Expand the array occurrences before each parent visit.
    for expected in [
        visit(a, 3, true, 4, 3),
        visit(b, 3, true, 4, 3),
        visit(b, 3, false, 3, 3),
        visit(a, 2, true, 3, 2),
        visit(b, 3, false, 3, 3),
        visit(b, 2, true, 3, 2),
        visit(b, 3, false, 2, 2),
        visit(b, 2, false, 2, 2),
        visit(a, 1, true, 2, 1),
        visit(b, 3, false, 2, 2),
        visit(b, 2, false, 2, 2),
        Realize(b.id),
    ] {
        assert_eq!(walk.step().unwrap(), expected);
    }
    walk.realized(b.id, Realization::Allocated(slab(b, &CLEAR)))
        .unwrap();
    for expected in [
        visit(b, 1, true, 2, 1),
        visit(b, 3, false, 1, 1),
        visit(b, 2, false, 1, 1),
        visit(b, 1, false, 1, 1),
        visit(a, 0, true, 1, 0),
        Complete,
        Complete,
    ] {
        assert_eq!(walk.step().unwrap(), expected);
    }
    drop(walk);

    assert_eq!(
        states[&a.id],
        ActivationState {
            status: 0,
            refs: [1, 1, 1, 1],
            ..start
        }
    );
    assert_eq!(
        states[&b.id],
        ActivationState {
            status: 1,
            refs: [0, 2, 4, 6],
            initialized: true,
            ..cold()
        }
    );
    assert_eq!(runtime.neighbors(b.id), Some((&[b.id][..], &[b.id][..])));
    assert_eq!(runtime.neighbors(a.id), Some((&a_ids[..], &[a.id][..])));
}

#[test]
fn pending_own_list_resumes_after_committed_descendants_and_skips_leaf_vis() {
    let [a, b, p, c, x, d] = [
        room(2, 0),
        room(1, 1),
        room(9, 2),
        room(7, 3),
        room(3, 4),
        room(4, 5),
    ];
    let c = LogicalRoom { flags: 0x10, ..c };
    let a_near = links(&[b.id]);
    let b_near = links(&[p.id, c.id]);
    let p_near = links(&[x.id]);
    let mut c_near = links(&[d.id]);
    c_near.slots[0] = VisSlotResult::ResolvedEmpty { destination: 913 };
    let mut incomplete = links(&[d.id]);
    incomplete.slots[0] = VisSlotResult::Unsupported {
        destination: 913,
        reason: UnsupportedVis::UnavailableGeometry,
    };
    let preset = ActivationState {
        preset_type: 2,
        tile_data: false,
        ..cold()
    };
    let owner_state = ActivationState {
        initialized: true,
        ..cold()
    };
    let mut results = Vec::new();

    for (delayed, provided) in [
        (false, Some(&c_near)),
        (true, None),
        (true, Some(&incomplete)),
    ] {
        let graph = [
            node(a, Some(&a_near)),
            node(b, Some(&b_near)),
            node(p, Some(&p_near)),
            node(c, provided),
            node(x, None),
            node(d, None),
        ];
        let mut states = HashMap::from([
            (a.id, owner_state),
            (b.id, cold()),
            (p.id, cold()),
            (c.id, preset),
            (x.id, cold()),
            (d.id, preset),
        ]);
        let mut runtime = ArchiveRoomRuntime::project(&graph, &[slab(a, &CLEAR)]).unwrap();
        let placement = runtime.place(a.id, a.origin).unwrap();
        let mut walk = ActivationWalk::new(&mut runtime, placement, &graph, &mut states).unwrap();

        assert_eq!(walk.step().unwrap(), visit(x, 3, true, 4, 3));
        assert_eq!(walk.step().unwrap(), visit(p, 2, true, 4, 2));
        if delayed {
            assert_eq!(walk.step().unwrap(), NeedNear(c.id));
            assert!(walk.supply_near(room(99, 9).id, &c_near).is_err());
            assert!(walk.supply_near(a.id, &b_near).is_err());
            assert!(walk.supply_near(c.id, &incomplete).is_err());
            assert!(walk.realized(b.id, Realization::EmptyTiles).is_err());
            assert!(walk.prepared(PrepareTiles(c.id)).is_err());
            assert_eq!(walk.step().unwrap(), NeedNear(c.id));
            walk.supply_near(c.id, &c_near).unwrap();
        }

        // D is only a depth-3 leaf. D's own links stay pending.
        assert_eq!(walk.step().unwrap(), PrepareTiles(d.id));
        assert!(walk.prepared(PrepareTiles(c.id)).is_err());
        assert!(walk.prepared(PreparePresets(d.id)).is_err());
        assert_eq!(walk.step().unwrap(), PrepareTiles(d.id));
        walk.prepared(PrepareTiles(d.id)).unwrap();
        assert_eq!(walk.step().unwrap(), PreparePresets(d.id));
        assert!(walk.prepared(PrepareTiles(d.id)).is_err());
        assert_eq!(walk.step().unwrap(), PreparePresets(d.id));
        walk.prepared(PreparePresets(d.id)).unwrap();
        assert_eq!(walk.step().unwrap(), visit(d, 3, true, 4, 3));
        assert_eq!(walk.step().unwrap(), visit(c, 2, true, 4, 4));

        let good = slab(b, &CLEAR);
        assert_eq!(walk.step().unwrap(), Realize(b.id));
        assert!(walk.realized(c.id, Realization::EmptyTiles).is_err());
        assert!(
            walk.realized(b.id, Realization::Allocated(slab(p, &CLEAR)))
                .is_err()
        );
        assert!(
            walk.realized(
                b.id,
                Realization::Allocated(InstalledRoomSlab {
                    cells: &CLEAR[..24],
                    ..good
                })
            )
            .is_err()
        );
        assert_eq!(walk.step().unwrap(), Realize(b.id));
        walk.realized(b.id, Realization::Allocated(good)).unwrap();
        assert!(walk.realized(b.id, Realization::EmptyTiles).is_err());
        assert_eq!(walk.step().unwrap(), visit(b, 1, true, 4, 1));
        assert_eq!(walk.step().unwrap(), visit(a, 0, true, 4, 0));
        assert_eq!(walk.step().unwrap(), Complete);
        drop(walk);

        assert_eq!(
            states[&a.id],
            ActivationState {
                status: 0,
                refs: [1, 0, 0, 0],
                ..owner_state
            }
        );
        assert_eq!(
            states[&b.id],
            ActivationState {
                status: 1,
                refs: [0, 1, 0, 0],
                initialized: true,
                ..cold()
            }
        );
        assert_eq!(
            states[&p.id],
            ActivationState {
                status: 2,
                refs: [0, 0, 1, 0],
                ..cold()
            }
        );
        assert_eq!(
            states[&c.id],
            ActivationState {
                refs: [0, 0, 1, 0],
                ..preset
            }
        );
        assert_eq!(
            states[&x.id],
            ActivationState {
                status: 3,
                refs: [0, 0, 0, 1],
                ..cold()
            }
        );
        assert_eq!(
            states[&d.id],
            ActivationState {
                status: 3,
                refs: [0, 0, 0, 1],
                tile_data: true,
                monster_presets: true,
                ..preset
            }
        );
        assert_eq!(runtime.neighbors(a.id), Some((&[b.id][..], &[][..])));
        assert_eq!(runtime.neighbors(b.id), Some((&[p.id, c.id][..], &[][..])));
        for leaf in [p, c, x, d] {
            assert!(runtime.neighbors(leaf.id).is_none());
        }
        results.push(states);
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(results[0], results[2]);
}

#[test]
fn depth_three_requests_only_the_missing_preparation_for_each_preset_type() {
    let [a, b, c] = [room(9, 0), room(1, 1), room(2, 2)];
    let leaves = [room(3, 3), room(4, 4), room(5, 5), room(6, 6), room(7, 7)];
    let a_near = links(&[b.id]);
    let b_near = links(&[c.id]);
    let c_near = links(&leaves.map(|r| r.id));
    let mut graph = vec![
        node(a, Some(&a_near)),
        node(b, Some(&b_near)),
        node(c, Some(&c_near)),
    ];
    graph.extend(leaves.map(|r| node(r, None)));
    let installed = ActivationState {
        initialized: true,
        ..cold()
    };
    let preset = ActivationState {
        preset_type: 2,
        ..cold()
    };
    let [outdoor, needs_tiles, needs_presets, ready, gated] = leaves;
    let mut states = HashMap::from([
        (a.id, installed),
        (b.id, installed),
        (c.id, cold()),
        (
            outdoor.id,
            ActivationState {
                tile_data: false,
                ..cold()
            },
        ),
        (
            needs_tiles.id,
            ActivationState {
                monster_presets: true,
                tile_data: false,
                ..preset
            },
        ),
        (needs_presets.id, preset),
        (
            ready.id,
            ActivationState {
                monster_presets: true,
                ..preset
            },
        ),
        (
            gated.id,
            ActivationState {
                status: 3,
                refs: [1, 0, 0, 0],
                tile_data: false,
                ..preset
            },
        ),
    ]);
    let mut runtime = ArchiveRoomRuntime::project(&graph, &[slab(a, &CLEAR)]).unwrap();
    let placement = runtime.place(a.id, a.origin).unwrap();
    let mut walk = ActivationWalk::new(&mut runtime, placement, &graph, &mut states).unwrap();
    for (r, prep) in [
        (outdoor, PrepareTiles(outdoor.id)),
        (needs_tiles, PrepareTiles(needs_tiles.id)),
        (needs_presets, PreparePresets(needs_presets.id)),
    ] {
        assert_eq!(walk.step().unwrap(), prep);
        walk.prepared(prep).unwrap();
        assert_eq!(walk.step().unwrap(), visit(r, 3, true, 4, 3));
    }
    for expected in [
        visit(ready, 3, true, 4, 3),
        visit(gated, 3, false, 3, 3),
        visit(c, 2, true, 4, 2),
        visit(b, 1, true, 4, 1),
        visit(a, 0, true, 4, 0),
        Complete,
    ] {
        assert_eq!(walk.step().unwrap(), expected);
    }
    drop(walk);
    assert_eq!(
        states[&outdoor.id],
        ActivationState {
            status: 3,
            refs: [0, 0, 0, 1],
            ..cold()
        }
    );
    for r in [needs_tiles, needs_presets, ready] {
        assert_eq!(
            states[&r.id],
            ActivationState {
                status: 3,
                refs: [0, 0, 0, 1],
                monster_presets: true,
                ..preset
            }
        );
    }
    assert_eq!(
        states[&gated.id],
        ActivationState {
            status: 3,
            refs: [1, 0, 0, 1],
            tile_data: false,
            ..preset
        }
    );
}

#[test]
fn depth_two_checks_preparation_status_and_only_the_inclusive_ref_prefix() {
    let a = room(11, 0);
    let b = room(5, 1);
    let children = [
        room(2, 2),
        room(3, 3),
        room(4, 4),
        room(7, 5),
        room(6, 6),
        room(9, 7),
        room(8, 8),
    ];
    let a_near = links(&[b.id]);
    let b_near = links(&children.map(|r| r.id));
    let empty = links(&[]);
    let mut graph = vec![node(a, Some(&a_near)), node(b, Some(&b_near))];
    graph.extend(children.map(|r| node(r, Some(&empty))));
    let cases = [
        (
            ActivationState {
                preset_type: 2,
                ..cold()
            },
            true,
            4,
        ),
        (
            ActivationState {
                preset_type: 2,
                tile_data: false,
                monster_presets: true,
                ..cold()
            },
            true,
            4,
        ),
        (cold(), true, 2),
        (
            ActivationState {
                status: 1,
                ..cold()
            },
            false,
            1,
        ),
        (
            ActivationState {
                status: 2,
                refs: [0, 1, 0, 0],
                ..cold()
            },
            false,
            2,
        ),
        (
            ActivationState {
                status: 2,
                refs: [0, 0, 0, 9],
                ..cold()
            },
            true,
            2,
        ),
        (
            ActivationState {
                preset_type: 2,
                monster_presets: true,
                ..cold()
            },
            true,
            2,
        ),
    ];
    let initialized = ActivationState {
        initialized: true,
        ..cold()
    };
    let mut states = HashMap::from([(a.id, initialized), (b.id, initialized)]);
    for (r, (initial, _, _)) in children.into_iter().zip(cases) {
        states.insert(r.id, initial);
    }
    let mut runtime = ArchiveRoomRuntime::project(&graph, &[slab(a, &CLEAR)]).unwrap();
    let placement = runtime.place(a.id, a.origin).unwrap();
    let mut walk = ActivationWalk::new(&mut runtime, placement, &graph, &mut states).unwrap();
    for (r, (initial, dispatched, after)) in children.into_iter().zip(cases) {
        assert_eq!(
            walk.step().unwrap(),
            visit(r, 2, dispatched, initial.status, after)
        );
    }
    assert_eq!(walk.step().unwrap(), visit(b, 1, true, 4, 1));
    assert_eq!(walk.step().unwrap(), visit(a, 0, true, 4, 0));
    assert_eq!(walk.step().unwrap(), Complete);
    drop(walk);
    for (r, (initial, _, after)) in children.into_iter().zip(cases) {
        let mut refs = initial.refs;
        refs[2] += 1;
        assert_eq!(
            states[&r.id],
            ActivationState {
                status: after,
                refs,
                ..initial
            }
        );
        assert!(runtime.neighbors(r.id).is_none());
    }
}

#[test]
fn empty_tiles_commit_initialization_once_and_allow_a_later_dispatch_without_a_slab() {
    let a = room(2, 0);
    let b = room(5, 1);
    let a_near = links(&[b.id, b.id]);
    let b_near = links(&[]);
    let graph = [node(a, Some(&a_near)), node(b, Some(&b_near))];
    let mut states = HashMap::from([
        (
            a.id,
            ActivationState {
                initialized: true,
                ..cold()
            },
        ),
        (b.id, cold()),
    ]);
    let mut runtime = ArchiveRoomRuntime::project(&graph, &[slab(a, &CLEAR)]).unwrap();
    let placement = runtime.place(a.id, a.origin).unwrap();
    let mut walk = ActivationWalk::new(&mut runtime, placement, &graph, &mut states).unwrap();
    assert_eq!(walk.step().unwrap(), Realize(b.id));
    walk.realized(b.id, Realization::EmptyTiles).unwrap();
    assert_eq!(walk.step().unwrap(), visit(b, 1, true, 4, 1));
    assert_eq!(walk.step().unwrap(), visit(b, 1, false, 1, 1));
    assert_eq!(walk.step().unwrap(), visit(a, 0, true, 4, 0));
    assert_eq!(walk.step().unwrap(), Complete);
    drop(walk);
    let empty = ActivationState {
        status: 1,
        refs: [0, 2, 0, 0],
        initialized: true,
        ..cold()
    };
    assert_eq!(states[&b.id], empty);
    assert!(runtime.neighbors(b.id).is_none());

    // Seed a separate counter-boundary input. MAX -> 0 on the skipped occurrence.
    // The following occurrence dispatches again while the empty initialization persists.
    states.insert(
        b.id,
        ActivationState {
            refs: [0, u16::MAX, 0, 7],
            ..empty
        },
    );
    let placement = runtime.place(a.id, a.origin).unwrap();
    let mut walk = ActivationWalk::new(&mut runtime, placement, &graph, &mut states).unwrap();
    assert_eq!(walk.step().unwrap(), visit(b, 1, false, 1, 1));
    assert_eq!(walk.step().unwrap(), visit(b, 1, true, 1, 1));
    assert_eq!(walk.step().unwrap(), visit(a, 0, false, 0, 0));
    assert_eq!(walk.step().unwrap(), Complete);
    drop(walk);
    assert_eq!(
        states[&b.id],
        ActivationState {
            refs: [0, 1, 0, 7],
            ..empty
        }
    );
    assert_eq!(states[&a.id].refs, [2, 0, 0, 0]);
    assert!(runtime.neighbors(b.id).is_none());
}

#[test]
fn rejected_inputs_leave_exactly_the_committed_prefix_visible_when_the_walk_is_dropped() {
    let [a, b, c, d] = [room(4, 0), room(1, 1), room(3, 2), room(2, 3)];
    let a_near = links(&[b.id]);
    let b_near = links(&[c.id]);
    let c_near = links(&[d.id]);
    let graph = [
        node(a, Some(&a_near)),
        node(b, Some(&b_near)),
        node(c, Some(&c_near)),
        node(d, None),
    ];
    let owner = ActivationState {
        initialized: true,
        ..cold()
    };
    let preset = ActivationState {
        preset_type: 2,
        tile_data: false,
        ..cold()
    };

    // Inspect the borrowed state directly after each suspended handler.
    for stop_after_tiles in [true, false] {
        let mut states = HashMap::from([
            (a.id, owner),
            (b.id, cold()),
            (c.id, cold()),
            (d.id, preset),
        ]);
        let mut runtime = ArchiveRoomRuntime::project(&graph, &[slab(a, &CLEAR)]).unwrap();
        let placement = runtime.place(a.id, a.origin).unwrap();
        let mut walk = ActivationWalk::new(&mut runtime, placement, &graph, &mut states).unwrap();
        assert_eq!(walk.step().unwrap(), PrepareTiles(d.id));
        walk.prepared(PrepareTiles(d.id)).unwrap();
        assert_eq!(walk.step().unwrap(), PreparePresets(d.id));
        assert!(walk.prepared(PreparePresets(c.id)).is_err());

        let mut expected_d = ActivationState {
            tile_data: true,
            ..preset
        };
        let mut expected_c = cold();
        if !stop_after_tiles {
            walk.prepared(PreparePresets(d.id)).unwrap();
            assert_eq!(walk.step().unwrap(), visit(d, 3, true, 4, 3));
            assert_eq!(walk.step().unwrap(), visit(c, 2, true, 4, 2));
            assert_eq!(walk.step().unwrap(), Realize(b.id));
            let bad = InstalledRoomSlab {
                origin: [6, 0],
                ..slab(b, &CLEAR)
            };
            assert!(walk.realized(b.id, Realization::Allocated(bad)).is_err());
            assert_eq!(walk.step().unwrap(), Realize(b.id));
            expected_d.monster_presets = true;
            expected_d.status = 3;
            expected_d.refs[3] = 1;
            expected_c.status = 2;
            expected_c.refs[2] = 1;
        }
        drop(walk);
        assert_eq!(
            states,
            HashMap::from([
                (a.id, owner),
                (b.id, cold()),
                (c.id, expected_c),
                (d.id, expected_d)
            ])
        );
        assert_eq!(runtime.neighbors(a.id), Some((&[b.id][..], &[][..])));
        for room in [b, c, d] {
            assert!(runtime.neighbors(room.id).is_none());
        }
    }
}

#[test]
fn collision_selected_owner_gets_priority_zero_and_the_marker_keeps_its_state() {
    let marker = room(4, 0);
    let owner = room(7, 1);
    let m_near = links(&[owner.id, marker.id]);
    let o_near = links(&[owner.id]);
    let graph = [node(marker, Some(&m_near)), node(owner, Some(&o_near))];
    let mut runtime =
        ArchiveRoomRuntime::project(&graph, &[slab(owner, &CLEAR), slab(marker, &BLOCKED)])
            .unwrap();
    let placement = runtime.place(marker.id, marker.origin).unwrap();
    assert_eq!((placement.room, placement.subtile), (owner.id, [6, 3]));
    let start = ActivationState {
        initialized: true,
        ..cold()
    };
    let mut states = HashMap::from([(owner.id, start), (marker.id, start)]);
    let mut walk = ActivationWalk::new(&mut runtime, placement, &graph, &mut states).unwrap();
    for expected in [
        visit(owner, 3, true, 4, 3),
        visit(owner, 2, true, 3, 2),
        visit(owner, 1, true, 2, 1),
        visit(owner, 0, true, 1, 0),
        Complete,
    ] {
        assert_eq!(walk.step().unwrap(), expected);
    }
    drop(walk);
    assert_eq!(states[&marker.id], start);
    assert_eq!(
        states[&owner.id],
        ActivationState {
            status: 0,
            refs: [1, 1, 1, 1],
            ..start
        }
    );
}
