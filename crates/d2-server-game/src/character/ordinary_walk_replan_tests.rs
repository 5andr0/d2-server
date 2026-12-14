use super::*;
use crate::path::FLAG_FIXED;

const FOLLOW: WalkGoal = WalkGoal::Player { unit_id: 2, position: [112, 100] };

fn started(goal: WalkGoal) -> (OrdinarySeat, WalkCursor) {
    let mut collision = WalkCollision::with_rooms([RoomGrid::new(80, 80, 64, 64, true)]);
    collision.set_center(0, Some([100, 100]));
    if let WalkGoal::Player { position, .. } = goal {
        collision.set_center(1, Some(position));
    }
    let seat = OrdinarySeat {
        collision: Arc::new(Mutex::new(collision)),
        seat: 0,
        life: 128,
        walk_velocity: 0x100,
        run_velocity: 0x900,
    };
    let mut cursor = WalkCursor::new([100, 100]);
    assert!(cursor.start(1, goal, false, &seat));
    assert_ne!(cursor.observe(1), WalkObservation::Quiet);
    (seat, cursor)
}

#[test]
fn following_refreshes_once_at_six_without_crossing_a_subtile() {
    let (seat, mut cursor) = started(FOLLOW);
    let mut collision = seat.collision.lock().unwrap();
    collision.set_center(1, Some([112, 105]));
    cursor.tick(2, &seat, &mut collision, Some([112, 105]));
    assert!(!cursor.dirty_at(2));
    assert_eq!(cursor.path.prev_target, [112, 100]);

    collision.set_center(1, Some([112, 106]));
    assert_eq!(cursor.tick(3, &seat, &mut collision, Some([112, 106])), [100, 100]);
    assert_eq!(cursor.destination, Some([112, 106]));
    assert!(cursor.dirty_at(3));
    assert!(matches!(cursor.observe(3), WalkObservation::BeginToUnit { target_type: 0, target_id: 2, .. }));
    assert_eq!(cursor.observe(3), WalkObservation::Quiet);
    cursor.tick(4, &seat, &mut collision, Some([112, 106]));
    assert_eq!(cursor.observe(4), WalkObservation::Quiet);
}

#[test]
fn failed_replan_consumes_the_refresh_and_only_reports_stop() {
    let (seat, mut cursor) = started(FOLLOW);
    let mut collision = seat.collision.lock().unwrap();
    collision.set_center(1, None);
    cursor.tick(2, &seat, &mut collision, Some([112, 201]));
    assert_eq!(cursor.destination, None);
    assert_eq!(cursor.observe(2), WalkObservation::Stop(seat.life));
    assert!(!cursor.path.take_owner_update());
}

#[test]
fn fixed_replacement_and_uninterrupted_ground_walk_stay_quiet() {
    let (seat, mut cursor) = started(FOLLOW);
    let mut collision = seat.collision.lock().unwrap();
    cursor.path.flags |= FLAG_FIXED;
    collision.set_center(1, Some([112, 106]));
    cursor.tick(2, &seat, &mut collision, Some([112, 106]));
    assert_eq!(cursor.path.prev_target, [112, 106]);
    assert_eq!(cursor.observe(2), WalkObservation::Quiet);

    let (seat, mut cursor) = started(WalkGoal::Point([112, 100]));
    cursor.tick(2, &seat, &mut seat.collision.lock().unwrap(), None);
    assert_eq!(cursor.destination, Some([112, 100]));
    assert_eq!(cursor.observe(2), WalkObservation::Quiet);
}
