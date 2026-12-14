//! Check each recipient's queue for one Act I Health Shrine on each accepted frame.

use d2_server::{
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    room_object::{
        ObjectRecord,
        health_shrine::{ShrineWorld, ViewerState},
    },
    seed::Seed,
};

const OLD: u32 = 0x0102_0304;
const NEW: u32 = 0x0102_0305;
const REVEAL: &[u8] = &[7, 16, 0, 32, 0, 2];
const HIDE: &[u8] = &[8, 16, 0, 32, 0, 2];
const REMOVE_OLD: &[u8] = &[10, 2, 4, 3, 2, 1];
const REMOVE_NEW: &[u8] = &[10, 2, 5, 3, 2, 1];
const OLD_NEUTRAL: &[u8] = &[0x51, 2, 4, 3, 2, 1, 77, 0, 83, 0, 165, 0, 0, 2];
const NEW_USED: &[u8] = &[0x51, 2, 5, 3, 2, 1, 77, 0, 83, 0, 165, 0, 2, 2];
const NEW_NEUTRAL: &[u8] = &[0x51, 2, 5, 3, 2, 1, 77, 0, 83, 0, 165, 0, 0, 2];
const NEW_RESET: &[u8] = &[0x0e, 2, 5, 3, 2, 1, 3, 0, 0, 0, 0, 0];

fn peers() -> [Peer; 4] {
    [(7, 92), (2, 41), (9, 73), (5, 16)].map(|(id, connection)| Peer {
        identity: PeerIdentity(id),
        connection: ConnectionId(connection),
    })
}

fn view(world: &mut ShrineWorld, peer: Peer, adjacent: bool) {
    assert!(world.set_view(peer, ViewerState { adjacent }));
}

fn expect_fifo(world: &mut ShrineWorld, peer: Peer, frame: i32, expected: &[&[u8]]) {
    let packets: Vec<_> = world
        .drain(peer)
        .into_iter()
        .map(|message| message.encode())
        .collect();
    let actual: Vec<_> = packets.iter().map(|p| p.as_slice()).collect();
    assert_eq!(actual, expected, "peer {peer:?} on frame {frame}");
}

fn expect_timers(world: &ShrineWorld, guid: u32, expected: &[(u8, i32)]) {
    let mut actual: Vec<_> = world
        .timers(guid)
        .iter()
        .map(|t| (t.kind, t.frame))
        .collect();
    actual.sort_unstable();
    assert_eq!(actual, expected, "timers of {guid:#010x}");
}

fn advance_quiet(world: &mut ShrineWorld, start: i32, end: i32) {
    for frame in start..=end {
        world.advance(frame).unwrap();
        for peer in peers() {
            expect_fifo(world, peer, frame, &[]);
        }
    }
}

fn original(first: i32) -> ShrineWorld {
    let mut world = ShrineWorld::new(0x0102_0303, Seed::from_words(123, 17));
    let actors = peers();
    for (peer, guid) in actors.into_iter().zip([33, 54, 7, 81]) {
        assert!(world.register(peer, guid));
    }
    view(&mut world, actors[0], true);
    world.advance(first).unwrap();
    expect_fifo(&mut world, actors[0], first, &[REVEAL, OLD_NEUTRAL]);
    for peer in &actors[1..] {
        expect_fifo(&mut world, *peer, first, &[]);
    }
    assert_eq!(world.live().unwrap().guid, OLD);
    assert_eq!(world.live().unwrap().mode, 0);
    assert_eq!(world.spawn_flag_argument(), 0);
    assert_eq!(world.shrine_seed().words(), (0x4d67_8eb8, 0x33));
    assert_eq!(world.bound_shrine_row(), Some(2));
    world
}

fn activated(world: &mut ShrineWorld, frame: i32) {
    let actors = peers();
    world.activate(frame, actors[0]).unwrap();
    world.advance(frame).unwrap();
    // Activation output is outside this retirement and recreation fixture.
    let _ = world.drain(actors[0]);
    for peer in &actors[1..] {
        expect_fifo(world, *peer, frame, &[]);
    }
    assert_eq!(world.live().unwrap().mode, 1);
    assert_eq!(world.activator(), Some(34));
    expect_timers(
        world,
        OLD,
        &[(1, frame + 17), (5, frame + 6001), (6, frame + 300)],
    );
}

fn leave(world: &mut ShrineWorld, frame: i32) {
    let actors = peers();
    view(world, actors[0], false);
    world.advance(frame).unwrap();
    expect_fifo(world, actors[0], frame, &[REMOVE_OLD, HIDE]);
    for peer in &actors[1..] {
        expect_fifo(world, *peer, frame, &[]);
    }
}

fn retired() -> ShrineWorld {
    let mut world = original(59999);
    activated(&mut world, 60000);
    assert_eq!(world.idle_samples(), Some(0));
    leave(&mut world, 60001);
    for frame in 60002..=60131 {
        advance_quiet(&mut world, frame, frame);
        assert!(world.record().is_none());
        let old = world.live().unwrap();
        assert_eq!(old.guid, OLD);
        assert_eq!(old.mode, if frame < 60017 { 1 } else { 2 });
        assert_eq!(world.idle_samples(), Some((frame - 60000) / 12));
    }
    let old = *world.live().unwrap();
    assert_eq!((old.spark, old.drop_code), (0, 0));
    assert_eq!(old.flags, 0x0300_0002);
    assert_eq!(old.flags_ex, 0x0600_0000);
    expect_timers(&world, OLD, &[(5, 66001), (6, 60300)]);
    advance_quiet(&mut world, 60132, 60132);
    assert!(world.live().is_none());
    assert_eq!(world.activator(), None);
    assert_eq!(world.bound_shrine_row(), None);
    assert_eq!(world.animation(), None);
    assert_eq!(world.idle_samples(), None);
    assert_eq!(
        world.record(),
        Some(&ObjectRecord {
            class_id: 77,
            position: [83, 165],
            mode: 2,
            flags: old.flags,
            flags_ex: old.flags_ex,
            saved_frame: 60132,
            identity_or_high: 1,
            spark_or_low: 0x01d1,
            shrine_id: 2,
            drop_code: old.drop_code,
        })
    );
    expect_timers(&world, OLD, &[]);
    assert_eq!(world.last_reset(), None);
    assert_eq!(world.reset_count(), 0);
    world
}

#[test]
fn archived_shrine_discards_old_timer_generation() {
    let mut world = retired();
    let archived = world.record().unwrap().clone();
    advance_quiet(&mut world, 60133, 66002);
    assert_eq!(world.record(), Some(&archived));
    assert!(world.live().is_none());
    expect_timers(&world, OLD, &[]);
    assert_eq!(world.last_reset(), None);
    assert_eq!(world.reset_count(), 0);
}

fn restore_and_observe(restore: i32, due: i32, steady: usize, entrant: usize) {
    let mut world = retired();
    let actors = peers();
    advance_quiet(&mut world, 60133, restore - 1);
    view(&mut world, actors[steady], true);
    // Both viewers remain adjacent in the shrine's act until the reset.
    view(&mut world, actors[3], true);
    world.advance(restore).unwrap();
    for (i, peer) in actors.into_iter().enumerate() {
        let expected: &[&[u8]] = if i == steady || i == 3 {
            &[REVEAL, NEW_USED]
        } else {
            &[]
        };
        expect_fifo(&mut world, peer, restore, expected);
    }
    let live = world.live().unwrap();
    assert_eq!((live.guid, live.mode, live.shrine_id), (NEW, 2, 2));
    assert_eq!((live.class_id, live.position), (77, [83, 165]));
    assert_eq!((live.spark, live.drop_code), (0, 0));
    assert_eq!(live.flags, 0x0300_0000);
    assert_eq!(live.flags_ex, 0x0600_0000);
    assert_eq!(world.spawn_flag_argument(), 0x0300_0002);
    assert_eq!(world.shrine_seed().words(), (0x6348_53cb, 0x2048_eaf6));
    assert_eq!(world.bound_shrine_row(), Some(2));
    assert_eq!(world.activator(), None);
    assert!(world.record().is_none());
    expect_timers(&world, OLD, &[]);
    expect_timers(&world, NEW, &[(5, due)]);
    assert_eq!(world.last_reset(), None);
    assert_eq!(world.reset_count(), 0);
    advance_quiet(&mut world, restore + 1, due - 1);
    assert_eq!(world.live().unwrap().mode, 2);
    view(&mut world, actors[entrant], true);
    world.advance(due).unwrap();
    for (i, peer) in actors.into_iter().enumerate() {
        let expected: &[&[u8]] = if i == steady || i == 3 {
            &[NEW_RESET]
        } else if i == entrant {
            &[REVEAL, NEW_NEUTRAL]
        } else {
            &[]
        };
        expect_fifo(&mut world, peer, due, expected);
    }
    assert_eq!(world.live().unwrap().mode, 0);
    assert_eq!(world.animation(), Some((256, 0, 0)));
    assert_eq!(world.activator(), None);
    assert_eq!(world.last_reset(), Some((NEW, due)));
    assert_eq!(world.reset_count(), 1);
    advance_quiet(&mut world, due + 1, due + 13);
    assert_eq!(world.live().unwrap().guid, NEW);
    assert_eq!(world.last_reset(), Some((NEW, due)));
    assert_eq!(world.reset_count(), 1);
    assert!(world.record().is_none());
    expect_timers(&world, OLD, &[]);
    expect_timers(&world, NEW, &[]);
}

#[test]
fn future_deadline_preserves_absolute_frame_and_former_viewer_receives_update() {
    restore_and_observe(65999, 66001, 0, 1);
}

#[test]
fn equal_deadline_waits_one_frame_and_former_viewer_enters_on_reset() {
    restore_and_observe(66001, 66002, 1, 0);
}

#[test]
fn elapsed_deadline_waits_one_frame_and_former_viewer_stays_outside() {
    restore_and_observe(66010, 66011, 1, 2);
}

#[test]
fn live_deadline_on_eleventh_sample_fires_before_snapshot() {
    let mut world = original(59998);
    activated(&mut world, 59999);
    // Last occupied sweep at 65868. Activation at 59999 places reset at 66000.
    for frame in 60000..=65868 {
        world.advance(frame).unwrap();
        for peer in peers() {
            let _ = world.drain(peer);
        }
    }
    assert_eq!(world.idle_samples(), Some(0));
    leave(&mut world, 65869);
    advance_quiet(&mut world, 65870, 65999);
    assert_eq!(world.idle_samples(), Some(10));
    assert_eq!(world.live().unwrap().mode, 2);
    assert_eq!(world.reset_count(), 0);
    advance_quiet(&mut world, 66000, 66000);
    assert_eq!(world.last_reset(), Some((OLD, 66000)));
    assert_eq!(world.reset_count(), 1);
    assert!(world.live().is_none());
    let saved = world.record().unwrap();
    assert_eq!(
        (
            saved.saved_frame,
            saved.mode,
            saved.identity_or_high,
            saved.spark_or_low
        ),
        (66000, 0, 0, 0)
    );
    view(&mut world, peers()[0], true);
    world.advance(66001).unwrap();
    expect_fifo(&mut world, peers()[0], 66001, &[REVEAL, NEW_NEUTRAL]);
    for peer in &peers()[1..] {
        expect_fifo(&mut world, *peer, 66001, &[]);
    }
    assert!(world.record().is_none());
    expect_timers(&world, NEW, &[]);
    advance_quiet(&mut world, 66002, 66014);
    assert_eq!(world.last_reset(), Some((OLD, 66000)));
    assert_eq!(world.reset_count(), 1);
}

#[test]
fn retired_viewer_cannot_consume_replacements_assignment_or_reset() {
    let mut world = retired();
    let old_peer = peers()[0];
    let replacement = Peer {
        connection: ConnectionId(old_peer.connection.0 + 1),
        ..old_peer
    };
    advance_quiet(&mut world, 60133, 66000);
    assert!(world.retire_viewer(old_peer));
    assert!(world.register(replacement, 207));
    view(&mut world, replacement, true);
    assert!(!world.set_view(old_peer, ViewerState { adjacent: false }));
    world.advance(66001).unwrap();
    expect_fifo(&mut world, old_peer, 66001, &[]);
    expect_fifo(&mut world, replacement, 66001, &[REVEAL, NEW_USED]);
    assert!(!world.retire_viewer(old_peer));
    view(&mut world, replacement, false);
    world.advance(66002).unwrap();
    expect_fifo(&mut world, old_peer, 66002, &[]);
    expect_fifo(
        &mut world,
        replacement,
        66002,
        &[NEW_RESET, REMOVE_NEW, HIDE],
    );
    for peer in &peers()[1..] {
        expect_fifo(&mut world, *peer, 66002, &[]);
    }
    assert_eq!(world.last_reset(), Some((NEW, 66002)));
    assert_eq!(world.reset_count(), 1);
}
