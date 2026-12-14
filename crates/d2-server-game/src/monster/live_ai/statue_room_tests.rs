use super::*;
use crate::quest::{Quests, Request};

#[test]
fn room_zero_is_valid_and_reset_clears_only_the_requested_portal_flag() {
    let (mut area, _) = alignment_pair();
    area.set_quests(Quests::new(1, true, 0));
    area.st.combat.extra.portal_rooms.insert(9);
    with_view(&mut area, 0, |view| {
        view.call(B::ToggleHasPortalFlagRoom, &[-1, 0]);
        view.call(B::ToggleHasPortalFlagRoom, &[99, 0]);
        view.call(B::ToggleHasPortalFlagRoom, &[0, 0]);
    });
    assert!(area.st.combat.extra.portal_rooms.contains(&0));
    with_view(&mut area, 0, |view| {
        view.call(B::ToggleHasPortalFlagRoom, &[0, 1]);
    });
    assert!(!area.st.combat.extra.portal_rooms.contains(&0));
    assert!(area.st.combat.extra.portal_rooms.contains(&9));
    assert_eq!(area.quests().unwrap().requests, [
        Request::RoomPortalFlag { room: 0, on: true },
        Request::RoomPortalFlag { room: 0, on: false },
    ]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn statue_room_flag_uses_the_logical_room_in_a_standalone_area() {
    let data = installed();
    // Summit presets become objects. Exercise the monster boundary directly in a standalone area.
    assert_eq!(data.with_ai(132), [537, 538, 539]);
    let mut area = data.area(Fixture::new(EXPANSION, &[(537, (100, 100))], &[]));
    with_view(&mut area, 0, |view| {
        let room = view.room(ai_id(0)).unwrap();
        view.call(B::ToggleHasPortalFlagRoom, &[room as i32, 0]);
    });
    assert!(area.st.combat.extra.portal_rooms.contains(&(ROOM as usize)));
    assert!(!area.st.combat.extra.portal_rooms.contains(&0));
}
