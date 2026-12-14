use std::cell::RefCell;

use d2_server::{
    accepted_frame::{FrameEffect, MixedAcceptedFrameWorld, run_mixed_accepted_frame},
    ground_item_sweep::{OwnerGroundItems, OwnerView, StampedUnit, StoredItem, SweepSetupError},
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    room_population::{ActiveRoom, LoadedAct, PopulationStep},
    room_retirement::IdleRoomWorld,
    unit_timers::{
        UnitTimer,
        mixed::{UnitTimerEdits, UnitTimerQueue},
    },
};
use d2_gs::monsters::{ServerUnitId, UnitRef};

const OWNER: Peer = Peer {
    identity: PeerIdentity(17),
    connection: ConnectionId(41),
};
const ITEM: u8 = 4;
const F: i32 = 1500;

fn unit(kind: u8, id: u32) -> UnitRef {
    UnitRef {
        unit_type: kind,
        id: ServerUnitId(id),
    }
}

fn resident<A>(kind: u8, id: u32, stamp: i32, data: A) -> StampedUnit<A> {
    StampedUnit {
        unit: unit(kind, id),
        stamp,
        data,
    }
}

fn act(id: usize, rooms: &[u8]) -> LoadedAct<usize, u8> {
    LoadedAct {
        id,
        dirty: false,
        rooms: rooms
            .iter()
            .map(|&id| ActiveRoom {
                id,
                initialized: true,
                inactive_restore_processed: true,
            })
            .collect(),
    }
}

struct Payload<'a>(&'static str, &'a RefCell<Vec<&'static str>>);
impl Drop for Payload<'_> {
    fn drop(&mut self) {
        self.1.borrow_mut().push(self.0);
    }
}

#[test]
fn sweep_visits_active_then_inactive_in_each_of_five_slots() {
    let log = RefCell::new(Vec::new());
    let active = |name, kind, id, stamp| resident(kind, id, stamp, Payload(name, &log));
    let stored = |name, stamp| StoredItem {
        stamp,
        data: Payload(name, &log),
    };
    // Setup order intentionally differs from the active room list in slot zero.
    let rooms = vec![
        (3, vec![active("second room", ITEM, 5, F)]),
        (
            9,
            vec![
                active("head", ITEM, 7, -1),
                active("monster", 1, 7, -1),
                active("permanent", ITEM, 8, 0),
                active("equal", ITEM, 9, F),
                active("later", ITEM, 10, F + 1),
            ],
        ),
        (4, vec![active("act two", ITEM, 11, F - 1)]),
        (2, vec![active("act four", ITEM, 12, F)]),
    ];
    let inactive = [
        vec![
            vec![
                stored("first record", -1),
                stored("equal inactive", F),
                stored("middle record", F - 1),
                stored("permanent inactive", 0),
                stored("tail record", 1),
                stored("later inactive", F + 1),
            ],
            vec![stored("second list", 1)],
        ],
        vec![vec![stored("unloaded one", 1)]],
        vec![vec![stored("inactive two", 1)]],
        vec![vec![stored("unloaded three", 1)]],
        vec![vec![stored("inactive four", 1)]],
    ];
    let mut ground = OwnerGroundItems::new(OWNER, rooms, inactive).unwrap();
    let loaded = [act(0, &[9, 3]), act(2, &[4]), act(4, &[2])];
    ground.apply(F, FrameEffect::SweepGroundItems, &loaded, None, |_| {
        panic!("sweep sent a reply")
    });
    assert_eq!(
        *log.borrow(),
        [
            "head",
            "equal",
            "second room",
            "first record",
            "middle record",
            "tail record",
            "second list",
            "unloaded one",
            "act two",
            "inactive two",
            "unloaded three",
            "act four",
            "inactive four",
        ]
    );
    assert_eq!(
        ground
            .residents(9)
            .iter()
            .map(|r| (r.data.0, r.stamp))
            .collect::<Vec<_>>(),
        [("monster", -1), ("permanent", 0), ("later", F + 1)]
    );
    assert_eq!(
        ground.inactive(0)[0]
            .iter()
            .map(|r| (r.data.0, r.stamp))
            .collect::<Vec<_>>(),
        [
            ("equal inactive", F),
            ("permanent inactive", 0),
            ("later inactive", F + 1)
        ]
    );
}

// These lists cover the viewer's entire previous neighborhood.
// The player and an item can share a numeric GUID in different unit-type tables.
fn view(peer: Peer, state: u8, adjacent: &'static [u8]) -> OwnerView<'static, u8> {
    OwnerView {
        peer,
        client_state: state,
        controlled: unit(0, 0x11223344),
        old_center: 1,
        old_adjacent: adjacent,
    }
}

#[test]
fn previous_neighborhood_filters_and_orders_deletes_until_global_clear() {
    let replacement = Peer {
        connection: ConnectionId(42),
        ..OWNER
    };
    for (peer, state, has_view, receives) in [
        (OWNER, 3, true, true),
        (OWNER, 4, true, true),
        (OWNER, 5, true, true),
        (OWNER, 2, true, false),
        (OWNER, 6, true, false),
        (OWNER, 4, false, false),
        (replacement, 4, true, false),
    ] {
        let rooms = vec![
            (
                1,
                vec![
                    resident(ITEM, 0x11223344, F, ()),
                    resident(ITEM, 0xa1b2c3d4, F, ()),
                ],
            ),
            (2, vec![resident(ITEM, 0x55667788, F, ())]),
            (
                3,
                vec![
                    resident(ITEM, 0x10203040, F, ()),
                    resident(ITEM, 0x20304050, 2 * F, ()),
                ],
            ),
        ];
        let mut ground = OwnerGroundItems::<u8>::new(OWNER, rooms, Default::default()).unwrap();
        let loaded = [act(0, &[1, 2, 3])];
        let mut replies = Vec::new();
        // No item was ever published to this viewer. Do not initialize a visibility ledger.
        ground.apply(F, FrameEffect::SweepGroundItems, &loaded, None, |_| {
            panic!("sweep sent a reply")
        });
        let old = has_view.then(|| view(peer, state, &[2, 1]));
        ground.apply(F + 7, FrameEffect::UpdateClients, &loaded, old, |r| {
            replies.push((r.to, r.message.encode()))
        });
        let expected = if receives {
            vec![
                (OWNER.connection, vec![0x0a, 4, 0x88, 0x77, 0x66, 0x55]),
                (OWNER.connection, vec![0x0a, 4, 0xd4, 0xc3, 0xb2, 0xa1]),
                (OWNER.connection, vec![0x0a, 4, 0x44, 0x33, 0x22, 0x11]),
            ]
        } else {
            vec![]
        };
        assert_eq!(
            replies, expected,
            "{peer:?}, state {state}, has_view {has_view}"
        );
        ground.apply(
            F + 7,
            FrameEffect::FreePendingRoomDeletes,
            &loaded,
            None,
            |_| panic!("clear sent a reply"),
        );
        // Expand the view (including the never-observed room), or restore the original owner.
        ground.apply(
            F + 8,
            FrameEffect::UpdateClients,
            &loaded,
            Some(view(OWNER, 4, &[1, 2, 3])),
            |_| panic!("cleared delete replayed for {peer:?}, state {state}, has_view {has_view}"),
        );
        // A fresh delete distinguishes a cleared list from a permanently silenced one.
        replies.clear();
        ground.apply(2 * F, FrameEffect::SweepGroundItems, &loaded, None, |_| {
            panic!("sweep sent a reply")
        });
        ground.apply(
            2 * F + 1,
            FrameEffect::UpdateClients,
            &loaded,
            Some(view(OWNER, 4, &[1, 2, 3])),
            |r| replies.push((r.to, r.message.encode())),
        );
        assert_eq!(
            replies,
            [(OWNER.connection, vec![0x0a, 4, 0x50, 0x40, 0x30, 0x20])]
        );
    }
}

// Each drop puts the item at the head of the room list.
// The head-first sweep then prepends each deletion, so the delete list is in drop order.
#[test]
fn dropped_items_link_at_the_room_head_and_join_the_generation() {
    let mut ground = OwnerGroundItems::<u8>::new(OWNER, Vec::new(), Default::default()).unwrap();
    ground
        .drop_ground_item(2, resident(ITEM, 0x0a0b0c0d, F, ()))
        .unwrap();
    ground
        .drop_ground_item(2, resident(ITEM, 0x01020304, F - 1, ()))
        .unwrap();
    ground
        .drop_ground_item(1, resident(ITEM, 0x05060708, 0, ()))
        .unwrap();
    assert_eq!(
        ground.drop_ground_item(1, resident(ITEM, 0x0a0b0c0d, F, ())),
        Err(SweepSetupError::DuplicateUnit)
    );
    assert_eq!(
        ground.residents(2),
        [
            resident(ITEM, 0x01020304, F - 1, ()),
            resident(ITEM, 0x0a0b0c0d, F, ())
        ]
    );
    let loaded = [act(0, &[1, 2])];
    ground.apply(F, FrameEffect::SweepGroundItems, &loaded, None, |_| {
        panic!("sweep sent a reply")
    });
    // The zero stamp is never due.
    assert_eq!(ground.residents(1), [resident(ITEM, 0x05060708, 0, ())]);
    assert!(ground.residents(2).is_empty());
    let mut replies = Vec::new();
    ground.apply(
        F + 1,
        FrameEffect::UpdateClients,
        &loaded,
        Some(view(OWNER, 4, &[1, 2])),
        |r| replies.push(r.message.encode()),
    );
    assert_eq!(
        replies,
        [
            vec![0x0a, 4, 0x0d, 0x0c, 0x0b, 0x0a],
            vec![0x0a, 4, 0x04, 0x03, 0x02, 0x01],
        ]
    );
    // A picked-up item leaves custody before any later sweep.
    ground
        .drop_ground_item(1, resident(ITEM, 0x0a0b0c0d, 2 * F, ()))
        .unwrap();
    assert!(ground.take_ground_item(1, ServerUnitId(0x0a0b0c0d)).is_some());
    ground.apply(F + 1, FrameEffect::FreePendingRoomDeletes, &loaded, None, |_| {});
    ground.apply(2 * F, FrameEffect::SweepGroundItems, &loaded, None, |_| {});
    ground.apply(
        2 * F + 1,
        FrameEffect::UpdateClients,
        &loaded,
        Some(view(OWNER, 4, &[1, 2])),
        |_| panic!("a picked-up item was swept"),
    );
}

struct FrameWorld {
    ground: OwnerGroundItems<u8, &'static str>,
    acts: [LoadedAct<usize, u8>; 1],
    timers: UnitTimerQueue<u8, ()>,
    idle_samples: i32,
    replies: Vec<(i32, FrameEffect, ConnectionId, Vec<u8>)>,
}

impl MixedAcceptedFrameWorld for FrameWorld {
    type Act = usize;
    type Action = ();
    fn apply(&mut self, frame: i32, effect: FrameEffect) {
        self.ground
            .apply(frame, effect, &self.acts, Some(view(OWNER, 4, &[1])), |r| {
                self.replies.push((frame, effect, r.to, r.message.encode()))
            });
    }
    fn population_parts(
        &mut self,
        _: i32,
    ) -> (
        &mut [LoadedAct<usize, u8>],
        impl FnMut(&usize, &ActiveRoom<u8>, PopulationStep),
    ) {
        (&mut self.acts, |_: &usize, _: &ActiveRoom<u8>, _| {
            unreachable!("act is already populated")
        })
    }
    fn mixed_timer_parts(
        &mut self,
        _: i32,
    ) -> (
        &mut UnitTimerQueue<u8, ()>,
        impl FnMut(&mut UnitTimerEdits<'_, u8, ()>, &UnitTimer<u8, Option<()>>),
    ) {
        (
            &mut self.timers,
            |_: &mut UnitTimerEdits<'_, u8, ()>, _: &UnitTimer<u8, Option<()>>| {
                unreachable!("empty timer queue")
            },
        )
    }
}

impl IdleRoomWorld for FrameWorld {
    type Room = u8;
    type Unit = u8;
    fn first_room(&self, act: usize) -> Option<u8> {
        (act == 0).then_some(1)
    }
    fn next_room(&self, _: u8) -> Option<u8> {
        None
    }
    fn has_clients(&self, _: u8) -> bool {
        true
    }
    fn idle_samples_mut(&mut self, _: u8) -> &mut i32 {
        &mut self.idle_samples
    }
    fn can_untile(&self, _: usize, _: u8) -> bool {
        false
    }
    fn first_unit(&self, _: u8) -> Option<u8> {
        unreachable!("occupied room")
    }
    fn next_unit(&self, _: u8) -> Option<u8> {
        unreachable!("occupied room")
    }
    fn save_or_detach(&mut self, _: u8) {
        unreachable!("occupied room")
    }
    fn remove_room(&mut self, _: usize, _: u8) {
        unreachable!("occupied room")
    }
}

#[test]
fn accepted_frame_skips_missed_sweeps_and_honors_completed_pickup_before_expiry() {
    let rooms = vec![(
        1,
        vec![
            resident(ITEM, 0x11223344, 2 * F, "picked up"),
            resident(ITEM, 0x55667788, F, "left on ground"),
        ],
    )];
    let mut world = FrameWorld {
        ground: OwnerGroundItems::new(OWNER, rooms, Default::default()).unwrap(),
        acts: [act(0, &[1])],
        timers: Default::default(),
        idle_samples: 0,
        replies: vec![],
    };
    for frame in [F - 1, F + 1, 2 * F - 1] {
        run_mixed_accepted_frame(frame, &mut world).unwrap();
        assert_eq!(world.ground.residents(1).len(), 2);
        assert!(world.replies.is_empty());
    }
    // Command success is supplied by the caller before this accepted world's phases.
    let claimed = world
        .ground
        .take_ground_item(1, ServerUnitId(0x11223344))
        .unwrap();
    assert_eq!(
        (claimed.unit, claimed.stamp, claimed.data),
        (unit(ITEM, 0x11223344), 2 * F, "picked up")
    );
    run_mixed_accepted_frame(2 * F, &mut world).unwrap();
    assert!(world.ground.residents(1).is_empty());
    assert!(world.replies.is_empty());
    run_mixed_accepted_frame(2 * F + 6, &mut world).unwrap();
    run_mixed_accepted_frame(2 * F + 7, &mut world).unwrap();
    assert_eq!(
        world.replies,
        [(
            2 * F + 6,
            FrameEffect::UpdateClients,
            OWNER.connection,
            vec![0x0a, 4, 0x88, 0x77, 0x66, 0x55]
        )]
    );
}
