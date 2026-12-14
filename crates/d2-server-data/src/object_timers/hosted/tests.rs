//! Check object creation, timer order and client packets for floor traps (196),
//! fires (160) and fissures (399). The control stream starts at `(0x12345678, 666)`.

use super::*;

struct Seed(u32, u32);

impl ObjectControlStream for Seed {
    fn draw(&mut self) -> u32 {
        let z = u64::from(self.0) * 0x6AC6_90C5 + u64::from(self.1);
        self.0 = z as u32;
        self.1 = (z >> 32) as u32;
        self.0
    }
}

fn seed() -> Seed {
    Seed(0x1234_5678, 666)
}

const DRAWS: [u32; 2] = [0x03BA_0CF2, 0xC437_E0CE];

fn class(class_id: u16, init_fn: u8) -> ObjectClass {
    ObjectClass {
        class_id,
        selectable: [false; 8],
        size_x: 1,
        frame_count: [1 << 8, 30 << 8, 1 << 8, 0, 0, 0, 0, 0],
        has_collision: [false; 8],
        pre_operate: false,
        modes: [true, true, true, false, false, false, false, false],
        subclass: 0,
        parm0: 0,
        init_fn,
    }
}

fn floor_trap() -> ObjectClass {
    class(196, 24)
}

fn fire() -> ObjectClass {
    ObjectClass {
        size_x: 0,
        frame_count: [0, 9 << 8, 26 << 8, 0, 0, 0, 0, 0],
        modes: [false, true, true, false, false, false, false, false],
        ..class(160, 22)
    }
}

fn fissure() -> ObjectClass {
    ObjectClass {
        size_x: 0,
        frame_count: [12 << 8, 49 << 8, 12 << 8, 0, 0, 0, 0, 0],
        has_collision: [true; 8],
        ..class(399, 58)
    }
}

fn owner_at(position: [i32; 2]) -> RoomPlayer {
    RoomPlayer {
        guid: 1,
        position,
        size_x: 2,
        mode: 1,
    }
}

fn world_object(guid: u32, class_id: u16, mode: u8) -> ServerMessage {
    ServerMessage::WorldObject(s2c::WorldObject {
        unit_type: 2,
        unit_id: guid,
        object: class_id,
        x: 20,
        y: 30,
        object_param: mode,
        interact_type: 0,
    })
}

fn state(guid: u32, mode: u32) -> ServerMessage {
    ServerMessage::Cast(CastPacket::ObjectState {
        unit_type: 2,
        unit_id: guid,
        message: 3,
        targetable: false,
        anim_mode: mode,
    })
}

fn sound(guid: u32, event: u16) -> ServerMessage {
    ServerMessage::PlaySound(s2c::PlaySound {
        unit_type: 2,
        unit_id: guid,
        sound: event,
    })
}

/// Run frames `first..=last` and collect each frame's egress.
fn run(
    objects: &mut HostedObjects<Seed>,
    first: i32,
    last: i32,
    players: &[RoomPlayer],
) -> Vec<(i32, Vec<ServerMessage>)> {
    let mut frames = Vec::new();
    for frame in first..=last {
        if objects.has_pending() {
            objects.create_pending(frame, || 7).unwrap();
        }
        objects.dispatch(frame, 0, players).unwrap();
        let mut out = Vec::new();
        objects.egress(&mut out);
        objects.clear_update_data();
        if !out.is_empty() {
            frames.push((frame, out));
        }
    }
    frames
}

#[test]
fn objects_bin_row_shifts_frame_counts_and_reads_init_fields() {
    let mut bin = vec![0; 4 + 2 * OBJECTS_RECORD_SIZE];
    bin[..4].copy_from_slice(&2u32.to_le_bytes());
    let record = &mut bin[4 + OBJECTS_RECORD_SIZE..];
    record[0xC4 + 1] = 1;
    record[0xD0..0xD4].copy_from_slice(&1u32.to_le_bytes());
    record[0xD8 + 4..0xD8 + 8].copy_from_slice(&30u32.to_le_bytes());
    record[0x120 + 2] = 1;
    record[0x13D] = 1;
    record[0x13F..0x142].copy_from_slice(&[1, 1, 1]);
    record[0x178..0x17C].copy_from_slice(&(-3i32).to_le_bytes());
    record[0x1B1] = 24;
    let row = ObjectClass::read(&bin, 1).unwrap();
    assert_eq!(row.class_id, 1);
    assert_eq!(row.selectable[..3], [false, true, false]);
    assert_eq!(row.size_x, 1);
    assert_eq!(row.frame_count[1], 30 << 8);
    assert!(row.has_collision[2]);
    assert!(row.pre_operate);
    assert_eq!(row.modes[..4], [true, true, true, false]);
    assert_eq!(row.parm0, -3);
    assert_eq!(row.init_fn, 24);
    assert_eq!(
        ObjectClass::read(&bin, 2),
        Err(ObjectClassError::MissingRow {
            class_id: 2,
            rows: 2
        })
    );
    assert_eq!(
        ObjectClass::read(&bin[..10], 0),
        Err(ObjectClassError::Truncated)
    );
}

#[test]
fn unsupported_rows_and_out_of_town_damage_are_refused() {
    let mut objects = HostedObjects::new(seed(), false);
    assert_eq!(
        objects.place(floor_trap(), [20, 30], 0),
        Err(PlaceError::CounterAttackOutsideTown { class_id: 196 })
    );
    assert_eq!(
        objects.place(class(1, 1), [20, 30], 0),
        Err(PlaceError::Class(ObjectClassError::UnsupportedInitFn {
            class_id: 1,
            init_fn: 1
        }))
    );
    let shrine = ObjectClass {
        subclass: 1,
        ..class(2, 0)
    };
    assert!(matches!(
        objects.place(shrine, [20, 30], 0),
        Err(PlaceError::Class(
            ObjectClassError::UnsupportedSubclass { .. }
        ))
    ));
    objects.place(fissure(), [20, 30], 0).unwrap();
}

#[test]
fn collision_distance_subtracts_half_sizes_and_weights_the_major_axis() {
    // Trap size 1 against player size 2: half sizes 0 and 1.
    assert_eq!(collision_distance(([20, 30], 1), ([20, 30], 2)), 0);
    assert_eq!(collision_distance(([20, 30], 1), ([21, 31], 2)), 0);
    assert_eq!(collision_distance(([20, 30], 1), ([22, 30], 2)), 1);
    assert_eq!(collision_distance(([20, 30], 1), ([23, 32], 2)), 2);
}

#[test]
fn floor_trap_arms_fires_and_rearms_on_a_standing_player_in_town() {
    let mut objects = HostedObjects::new(seed(), true);
    objects.place(floor_trap(), [20, 30], 0).unwrap();
    let frames = run(&mut objects, 100, 230, &[owner_at([20, 30])]);
    assert_eq!(
        frames,
        vec![
            // The floor trap keeps its initial mode, so only the creation packet is due.
            (100, vec![world_object(7, 196, 0)]),
            // After 25 frames, contact plays the arming sound and arms the trap.
            (125, vec![sound(7, 13)]),
            // The trap fires and enters Operating. Town suppresses the counterattack.
            (150, vec![state(7, 1)]),
            // The operating delay is `(FrameCnt[1] >> 8) + 1`, or 31 frames.
            (181, vec![state(7, 0)]),
            // Fifteen frames later the idle state sees the player again.
            (196, vec![sound(7, 13)]),
            (221, vec![state(7, 1)]),
        ]
    );
    assert_eq!(objects.objects()[0].unit.shrine_id, 2);
}

#[test]
fn floor_trap_without_contact_only_reschedules() {
    let mut objects = HostedObjects::new(seed(), true);
    objects.place(floor_trap(), [20, 30], 0).unwrap();
    let frames = run(&mut objects, 100, 200, &[owner_at([22, 30])]);
    assert_eq!(frames, vec![(100, vec![world_object(7, 196, 0)])]);
}

#[test]
fn fire_starts_opened_with_state_and_draws_its_trap_timer_from_object_control() {
    let mut objects = HostedObjects::new(seed(), true);
    objects.place(fire(), [20, 30], 0).unwrap();
    let frames = run(&mut objects, 100, 125, &[owner_at([20, 30])]);
    // This fire lacks mode 0, so initialization switches it to mode 2.
    // Placement then links it to the room exactly once.
    assert_eq!(
        frames,
        vec![(100, vec![world_object(7, 160, 2), state(7, 2)])]
    );
    // The timer at frame 125 draws once despite the town damage exemption.
    // The next draw follows `draw % 0x23 + 0xF` frames later.
    let draws = |objects: &HostedObjects<Seed>| {
        let mut probe = seed();
        (0..4)
            .position(|_| {
                (probe.0, probe.1) == (objects.control.0, objects.control.1) || {
                    probe.draw();
                    false
                }
            })
            .unwrap()
    };
    assert_eq!(draws(&objects), 1);
    let next = 125 + (DRAWS[0] % 0x23 + 0xF) as i32;
    assert!(run(&mut objects, 126, next - 1, &[]).is_empty());
    assert_eq!(draws(&objects), 1);
    assert!(run(&mut objects, next, next, &[]).is_empty());
    assert_eq!(draws(&objects), 2);
}

#[test]
fn fissure_draws_its_first_day_night_timer_at_creation() {
    let mut objects = HostedObjects::new(seed(), true);
    objects.place(fissure(), [20, 30], 0).unwrap();
    let first = 100 + (DRAWS[0] % 0xFA + 0x19) as i32;
    let frames = run(&mut objects, 100, first, &[]);
    // Class 399 in Neutral draws again, enters Operating and arms the slot-1 follow-up.
    assert_eq!(
        frames,
        vec![
            (100, vec![world_object(7, 399, 0)]),
            (first, vec![state(7, 1)]),
        ]
    );
    let opened = first + 50;
    let frames = run(&mut objects, first + 1, opened, &[]);
    // Opening writes the mode directly, so no room update or packet follows.
    assert!(frames.is_empty());
    assert_eq!(objects.objects()[0].unit.mode, 2);
}

#[test]
fn pre_operate_draw_selects_opened_mode_on_a_zero_remainder() {
    // Find a seed whose first draw is divisible by 14 to trigger `PreOperate`.
    let class = ObjectClass {
        pre_operate: true,
        ..class(5, 0)
    };
    let mut objects = HostedObjects::new(seed(), true);
    objects.place(class, [20, 30], 0).unwrap();
    let frames = run(&mut objects, 1, 1, &[]);
    let opened = DRAWS[0] % 0xE == 0;
    let expected = if opened {
        vec![world_object(7, 5, 2), state(7, 2)]
    } else {
        vec![world_object(7, 5, 0)]
    };
    assert_eq!(frames, vec![(1, expected)]);
}

#[test]
fn update_list_is_newest_first_and_cleared_each_frame() {
    let mut objects = HostedObjects::new(seed(), true);
    objects.place(floor_trap(), [20, 30], 0).unwrap();
    objects.place(floor_trap(), [20, 30], 0).unwrap();
    let mut guid = 0;
    objects
        .create_pending(10, || {
            guid += 1;
            guid
        })
        .unwrap();
    let mut out = Vec::new();
    objects.egress(&mut out);
    let guids: Vec<_> = out
        .iter()
        .map(|message| match message {
            ServerMessage::WorldObject(object) => object.unit_id,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(guids, [2, 1]);
    objects.clear_update_data();
    let mut out = Vec::new();
    objects.egress(&mut out);
    assert!(out.is_empty());
}
