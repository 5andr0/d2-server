use super::*;

use OwnerMovementMode::{Neutral, Run, TownWalk, Walk};

const START: &[u8] = &[0x53];
const STOP: &[u8] = &[0x54];
const RUN_EAST: &[u8] = &[0x03, 89, 0, 116, 0];
const WALK_EAST: &[u8] = &[0x01, 89, 0, 116, 0];
const RUN_WEST: &[u8] = &[0x03, 85, 0, 116, 0];
const ROOM: AuthoredRoom = AuthoredRoom {
    entry: [85, 116],
    ..WALK_ROOM
};

// Save zero stamina. Loading restores the maximum before the owner can issue commands.
fn open_owner(
    max_stamina_q8: u32,
    idle_delay: Option<u64>,
) -> (tempfile::TempDir, CharacterAdmission) {
    let (data, mut bytes) = prepared_idle_status_data_and_save();
    let width = |id| (6..=11).contains(&id).then_some((21, 0));
    assert!(replace_parameterless_stat(&mut bytes, 10, 0, width).unwrap());
    replace_parameterless_stat(&mut bytes, 11, max_stamina_q8, width).unwrap();
    update_checksum(&mut bytes);
    let path = data.path().join("movement.d2s");
    fs::write(&path, bytes).unwrap();
    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
    let room = ROOM.spec(Some(AUTHORED_ACT));
    let (_, app) = match idle_delay {
        Some(delay) => CharacterAdmission::open_with_prepared_idle_status(
            &path,
            HASH,
            TOKEN,
            &mut archives,
            room,
            NonZeroU64::new(delay).unwrap(),
        ),
        None => CharacterAdmission::open_with_prepared_room(
            &path,
            None,
            HASH,
            TOKEN,
            &mut archives,
            room,
        ),
    }
    .unwrap();
    (data, app)
}

fn load(app: &mut CharacterAdmission) {
    assert!(matches!(
        app.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert!(app.owner_ready_for_load_complete());
}

fn decoded(packets: &[&[u8]]) -> Vec<ClientMessage> {
    packets
        .iter()
        .map(|bytes| ClientMessage::decode(bytes).unwrap())
        .collect()
}

#[track_caller]
fn advance(app: &mut CharacterAdmission, frame: u64, packets: &[&[u8]], reply: &[u8]) {
    let output = app.advance_ready_owner(frame, &decoded(packets)).unwrap();
    let bytes: Vec<_> = output.iter().flat_map(ServerMessage::encode).collect();
    assert_eq!(bytes, reply, "ready-owner output at frame {frame}");
}

#[track_caller]
fn expect_owner(
    app: &CharacterAdmission,
    mode: OwnerMovementMode,
    x: u16,
    destination_x: Option<u16>,
) {
    let owner = app.ready_owner().unwrap();
    assert_eq!(owner.movement_mode, mode);
    assert_eq!(owner.placement.position, [x, 116]);
    assert_eq!(owner.walk_destination, destination_x.map(|x| [x, 116]));
}

#[test]
fn restored_stamina_drives_run_walk_run_and_survives_town_arrival() {
    // Existing idle-status 0x96 at (89,116), 29 whole stamina, zero offsets.
    const ARRIVAL: &[u8] = &[0x96, 29, 0x80, 0x2c, 0, 0x3a, 0, 0, 0];
    let (_data, mut app) = open_owner(29 << 8, Some(3));
    load(&mut app);
    expect_owner(&app, Neutral, 85, None);
    assert_eq!(app.ready_owner().unwrap().town_stamina_q8, Some(29 << 8));
    advance(&mut app, 1, &[RUN_EAST], &[]);
    expect_owner(&app, Run, 86, Some(89));
    advance(&mut app, 2, &[STOP], &[]);
    expect_owner(&app, Walk, 87, Some(89));
    advance(&mut app, 3, &[START], &[]);
    expect_owner(&app, Run, 88, Some(89));
    advance(&mut app, 4, &[], ARRIVAL);
    expect_owner(&app, Neutral, 89, None);
    assert_eq!(app.ready_owner().unwrap().town_stamina_q8, Some(29 << 8));
    advance(&mut app, 5, &[START, STOP], &[]);
    expect_owner(&app, Neutral, 89, None);
}

#[test]
fn ordered_toggle_batches_preserve_the_first_traversable_destination_and_single_step() {
    let (_data, mut app) = open_owner(29 << 8, Some(100));
    load(&mut app);
    // Outside the room, then a traversable Run, then a competing vertical Walk.
    advance(
        &mut app,
        1,
        &[
            STOP,
            &[0x01, 84, 0, 116, 0],
            RUN_EAST,
            &[0x01, 85, 0, 118, 0],
        ],
        &[],
    );
    expect_owner(&app, Run, 86, Some(89));
    advance(&mut app, 2, &[STOP, START], &[]);
    expect_owner(&app, Run, 87, Some(89));
    advance(&mut app, 3, &[START, STOP], &[]);
    expect_owner(&app, Walk, 88, Some(89));
    advance(&mut app, 4, &[STOP], &[]);
    expect_owner(&app, Neutral, 89, None);
    // Here STOP follows the new point command in the same frame.
    advance(&mut app, 5, &[RUN_WEST, STOP], &[]);
    expect_owner(&app, Walk, 88, Some(85));
    advance(&mut app, 6, &[STOP], &[]);
    expect_owner(&app, Walk, 87, Some(85));
    advance(&mut app, 7, &[START, START], &[]);
    expect_owner(&app, Run, 86, Some(85));
    advance(&mut app, 8, &[], &[]);
    expect_owner(&app, Neutral, 85, None);
}

#[test]
fn fresh_town_walk_ignores_start_and_stop_running_even_with_stamina() {
    let (_data, mut app) = open_owner(29 << 8, Some(100));
    load(&mut app);
    advance(&mut app, 1, &[START, STOP], &[]);
    expect_owner(&app, Neutral, 85, None);
    advance(&mut app, 2, &[WALK_EAST], &[]);
    expect_owner(&app, TownWalk, 86, Some(89));
    advance(&mut app, 3, &[START], &[]);
    expect_owner(&app, TownWalk, 87, Some(89));
    advance(&mut app, 4, &[STOP], &[]);
    expect_owner(&app, TownWalk, 88, Some(89));
    advance(&mut app, 5, &[], &[]);
    expect_owner(&app, Neutral, 89, None);
}

#[test]
fn one_q8_stamina_unit_qualifies_run_and_repeated_start_preserves_it() {
    let (_data, mut app) = open_owner(1, Some(1));
    load(&mut app);
    assert_eq!(app.ready_owner().unwrap().town_stamina_q8, Some(1));
    advance(&mut app, 1, &[RUN_EAST], &[]);
    expect_owner(&app, Run, 86, Some(89));
    advance(&mut app, 2, &[START], &[]);
    expect_owner(&app, Run, 87, Some(89));
    advance(&mut app, 3, &[STOP, START], &[]);
    expect_owner(&app, Run, 88, Some(89));
    advance(&mut app, 4, &[], &[]);
    expect_owner(&app, Neutral, 89, None);
    assert_eq!(app.ready_owner().unwrap().town_stamina_q8, Some(1));
}

#[test]
fn admitted_zero_effective_stamina_falls_back_to_town_walk_and_suppresses_idle_status() {
    let (_data, mut app) = open_owner(0, Some(1));
    load(&mut app);
    assert_eq!(app.ready_owner().unwrap().town_stamina_q8, Some(0));
    expect_owner(&app, Neutral, 85, None);
    advance(&mut app, 1, &[RUN_EAST], &[]);
    expect_owner(&app, TownWalk, 86, Some(89));
    advance(&mut app, 2, &[START], &[]);
    expect_owner(&app, TownWalk, 87, Some(89));
    advance(&mut app, 3, &[STOP], &[]);
    expect_owner(&app, TownWalk, 88, Some(89));
    advance(&mut app, 4, &[], &[]);
    expect_owner(&app, Neutral, 89, None);
    advance(&mut app, 5, &[], &[]);
    assert_eq!(app.ready_owner().unwrap().town_stamina_q8, Some(0));
}

#[test]
fn unloaded_released_and_plain_prepared_owners_ignore_run_controls() {
    let (data, mut app) = open_owner(29 << 8, Some(100));
    let source = data.path().join("movement.d2s");
    let original = fs::read(&source).unwrap();
    let inputs = &[RUN_EAST, STOP, START];
    advance(&mut app, 1, inputs, &[]);
    assert!(app.ready_owner().is_none());
    load(&mut app);
    assert!(app.advance(2, &decoded(inputs)).unwrap().is_empty());
    expect_owner(&app, Neutral, 85, None);
    advance(&mut app, 2, inputs, &[]);
    expect_owner(&app, Run, 86, Some(89));
    app.save().unwrap();
    advance(&mut app, 3, inputs, &[]);
    assert!(app.ready_owner().is_none());
    load(&mut app);
    expect_owner(&app, Neutral, 85, None);
    advance(&mut app, 4, &[START], &[]);
    expect_owner(&app, Neutral, 85, None);
    assert_eq!(fs::read(source).unwrap(), original);

    let (_data, mut plain) = open_owner(29 << 8, None);
    load(&mut plain);
    assert_eq!(plain.ready_owner().unwrap().town_stamina_q8, None);
    advance(&mut plain, 1, inputs, &[]);
    expect_owner(&plain, Neutral, 85, None);
    // Existing plain movement still accepts a walk on the very same corridor.
    advance(&mut plain, 2, &[WALK_EAST], &[]);
    let owner = plain.ready_owner().unwrap();
    assert_eq!(owner.placement.position, [86, 116]);
    assert_eq!(owner.walk_destination, Some([89, 116]));
}

#[test]
fn late_far_points_correct_the_owner_after_an_inclusive_range_stamp() {
    const REASSIGN: &[u8] = &[0x15, 0, 1, 0, 0, 0, 85, 0, 116, 0, 1];
    let (_data, mut app) = open_owner(29 << 8, Some(200));
    load(&mut app);
    // x=135 is +50: it stamps frame 30 even though collision rejects the route.
    advance(&mut app, 30, &[&[0x03, 135, 0, 116, 0]], &[]);
    advance(&mut app, 55, &[&[0x01, 136, 0, 116, 0]], &[]);
    advance(&mut app, 56, &[&[0x03, 34, 0, 116, 0]], REASSIGN);
    expect_owner(&app, Neutral, 85, None);
    // A y=-50 Walk stamps the same clock that gates the +51 Run correction.
    advance(&mut app, 57, &[&[0x01, 85, 0, 66, 0]], &[]);
    advance(&mut app, 82, &[&[0x03, 85, 0, 167, 0]], &[]);
    advance(&mut app, 83, &[&[0x01, 85, 0, 167, 0]], REASSIGN);
    expect_owner(&app, Neutral, 85, None);
}
