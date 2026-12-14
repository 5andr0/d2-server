//! Check the order of visibility callbacks for realized room lists.

use d2_server::multi_peer::{ConnectionId, Peer, PeerIdentity};
use d2_server::room_visibility::{
    Neighborhood, Observer, RoomView, VisibilityEffect, VisibilityEffect::*, update_live_visibility,
};
use d2_gs::monsters::{ServerUnitId, UnitRef};

// Two handles may carry the same delete-record identity across incarnations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Handle {
    id: UnitRef,
    incarnation: u16,
}

const fn handle(unit_type: u8, id: u32, incarnation: u16) -> Handle {
    Handle {
        id: UnitRef {
            unit_type,
            id: ServerUnitId(id),
        },
        incarnation,
    }
}

const LEFT: Handle = handle(0, 73, 4);
const RIGHT: Handle = handle(0, 31, 9);
const OTHER_TYPE: Handle = handle(2, 73, 6);
const EARLIER: Handle = handle(0, 73, 3);

fn observer(identity: u16, connection: u64, controlled: Handle) -> Observer<Handle> {
    Observer {
        peer: Peer {
            identity: PeerIdentity(identity),
            connection: ConnectionId(connection),
        },
        controlled,
        controlled_id: controlled.id,
        act_has_first_level: true,
    }
}

fn room<'a>(
    room: u16,
    deletes: &'a [UnitRef],
    dirty: &'a [Handle],
    residents: &'a [Handle],
) -> RoomView<'a, u16, Handle> {
    RoomView {
        room,
        deletes,
        dirty,
        residents,
    }
}

fn around<'a>(
    center: u16,
    adjacent: &'a [RoomView<'a, u16, Handle>],
) -> Neighborhood<'a, u16, Handle> {
    Neighborhood { center, adjacent }
}

fn callbacks(
    viewer: Observer<Handle>,
    before: Neighborhood<'_, u16, Handle>,
    after: Neighborhood<'_, u16, Handle>,
) -> Vec<VisibilityEffect<u16, Handle>> {
    let mut effects = Vec::new();
    update_live_visibility(viewer, before, after, |recipient, effect| {
        assert_eq!(recipient, viewer.peer, "recipient of {effect:?}");
        effects.push(effect);
    });
    effects
}

#[test]
fn separated_observers_dispatch_only_their_previous_lists_at_the_same_center() {
    let left = observer(5, 107, LEFT);
    let right = observer(11, 45, RIGHT);
    let west = [
        room(52, &[LEFT.id, OTHER_TYPE.id], &[OTHER_TYPE, LEFT], &[]),
        room(13, &[RIGHT.id], &[EARLIER], &[]),
    ];
    let east = [room(84, &[RIGHT.id, LEFT.id], &[RIGHT], &[])];
    // A changed snapshot with the same center cannot start a membership diff.
    let later = [room(78, &[OTHER_TYPE.id], &[OTHER_TYPE], &[OTHER_TYPE])];
    assert_eq!(
        callbacks(left, around(52, &west), around(52, &later)),
        [
            PreviousDelete(52, OTHER_TYPE.id),
            PreviousDelete(13, RIGHT.id),
            DispatchDirty(52, OTHER_TYPE),
            DispatchDirty(52, LEFT),
            DispatchDirty(13, EARLIER),
            AfterPreviousUpdates,
        ]
    );
    assert_eq!(
        callbacks(right, around(84, &east), around(84, &east)),
        [
            PreviousDelete(84, LEFT.id),
            DispatchDirty(84, RIGHT),
            AfterPreviousUpdates,
        ]
    );
}

#[test]
fn crossing_preserves_shared_rooms_and_orders_room_and_resident_callbacks() {
    let old = [
        room(61, &[RIGHT.id], &[OTHER_TYPE], &[RIGHT, LEFT]),
        room(20, &[OTHER_TYPE.id], &[LEFT], &[EARLIER]),
        room(14, &[], &[], &[OTHER_TYPE]),
    ];
    let new = [
        room(82, &[RIGHT.id], &[RIGHT], &[EARLIER, LEFT, RIGHT]),
        room(20, &[], &[], &[EARLIER]),
        room(37, &[OTHER_TYPE.id], &[OTHER_TYPE], &[OTHER_TYPE]),
    ];
    assert_eq!(
        callbacks(observer(5, 107, LEFT), around(61, &old), around(82, &new)),
        [
            PreviousDelete(61, RIGHT.id),
            PreviousDelete(20, OTHER_TYPE.id),
            DispatchDirty(61, OTHER_TYPE),
            DispatchDirty(20, LEFT),
            AfterPreviousUpdates,
            Reveal(82),
            AddClient(82),
            InitResident(82, EARLIER),
            InitResident(82, RIGHT),
            Reveal(37),
            AddClient(37),
            InitResident(37, OTHER_TYPE),
            RemoveResident(61, RIGHT),
            RemoveResident(61, LEFT),
            RemoveClient(61),
            Hide(61),
            UpdateControlledPosition(61),
            RemoveResident(14, OTHER_TYPE),
            RemoveClient(14),
            Hide(14),
            SetClientRoom(82),
        ]
    );
}

#[test]
fn absent_first_level_skips_dirty_dispatch_while_membership_changes() {
    let viewer = Observer {
        act_has_first_level: false,
        ..observer(11, 45, RIGHT)
    };
    let shared = room(44, &[RIGHT.id, LEFT.id], &[RIGHT], &[LEFT]);
    let old = [shared, room(72, &[], &[OTHER_TYPE], &[OTHER_TYPE])];
    let new = [room(36, &[], &[], &[LEFT, RIGHT]), shared];
    assert_eq!(
        callbacks(viewer, around(44, &old), around(36, &new)),
        [
            PreviousDelete(44, LEFT.id),
            AfterPreviousUpdates,
            Reveal(36),
            AddClient(36),
            InitResident(36, LEFT),
            RemoveResident(72, OTHER_TYPE),
            RemoveClient(72),
            Hide(72),
            SetClientRoom(36),
        ]
    );
}

#[test]
fn repeated_neighbors_keep_their_callback_positions() {
    // Callback inputs exercise the traversal for repeated list entries.
    let shared = room(55, &[RIGHT.id], &[RIGHT], &[OTHER_TYPE]);
    let leaving = room(48, &[], &[LEFT], &[RIGHT]);
    let entering = room(67, &[], &[], &[EARLIER]);
    let old = [leaving, shared, leaving, shared];
    let new = [entering, shared, room(23, &[], &[], &[]), entering];
    assert_eq!(
        callbacks(observer(5, 107, LEFT), around(48, &old), around(67, &new)),
        [
            PreviousDelete(55, RIGHT.id),
            PreviousDelete(55, RIGHT.id),
            DispatchDirty(48, LEFT),
            DispatchDirty(55, RIGHT),
            DispatchDirty(48, LEFT),
            DispatchDirty(55, RIGHT),
            AfterPreviousUpdates,
            Reveal(67),
            AddClient(67),
            InitResident(67, EARLIER),
            Reveal(23),
            AddClient(23),
            Reveal(67),
            AddClient(67),
            InitResident(67, EARLIER),
            RemoveResident(48, RIGHT),
            RemoveClient(48),
            Hide(48),
            UpdateControlledPosition(48),
            RemoveResident(48, RIGHT),
            RemoveClient(48),
            Hide(48),
            UpdateControlledPosition(48),
            SetClientRoom(67),
        ]
    );
}

#[test]
fn reentry_initializes_the_returning_observers_view_again() {
    let returning = observer(5, 107, LEFT);
    let staying = observer(11, 45, RIGHT);
    let occupied = [room(65, &[], &[RIGHT], &[RIGHT])];
    let away = [room(28, &[], &[], &[])];
    let home = around(65, &occupied);
    let remote = around(28, &away);
    assert_eq!(
        callbacks(returning, home, remote),
        [
            DispatchDirty(65, RIGHT),
            AfterPreviousUpdates,
            Reveal(28),
            AddClient(28),
            RemoveResident(65, RIGHT),
            RemoveClient(65),
            Hide(65),
            UpdateControlledPosition(65),
            SetClientRoom(28),
        ]
    );
    assert_eq!(
        callbacks(staying, home, home),
        [DispatchDirty(65, RIGHT), AfterPreviousUpdates]
    );
    assert_eq!(
        callbacks(returning, remote, home),
        [
            AfterPreviousUpdates,
            Reveal(65),
            AddClient(65),
            InitResident(65, RIGHT),
            RemoveClient(28),
            Hide(28),
            UpdateControlledPosition(28),
            SetClientRoom(65),
        ]
    );
}
