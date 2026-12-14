//! Object timer tests start at `(0x12345678, 666)`. Each draw splits
//! `low * 0x6AC690C5 + high` into the next low and high words.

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

/// The first four draws from `seed()`.
const DRAWS: [u32; 4] = [0x03BA_0CF2, 0xC437_E0CE, 0x9A55_CBE3, 0x081E_EAF2];

const ROW: ObjectRow = ObjectRow {
    operating_frame_count: 0x0F00,
    has_opened_mode: true,
    opened_collision: false,
    parm0: 2,
    shrine: false,
};

fn object(class_id: i32, mode: i32) -> ObjectUnit {
    ObjectUnit {
        class_id,
        mode,
        shrine_id: 0,
        activating_player_guid: 0,
    }
}

type E = ObjectEffect<u32>;

fn ev(kind: u8, frame: i32) -> E {
    ObjectEffect::SetEvent { kind, frame }
}

#[test]
fn random_cycle_object_draws_the_control_stream_then_enters_operating() {
    for start in [mode::NEUTRAL, mode::OPENED] {
        let mut s = seed();
        let mut unit = object(RANDOM_CYCLE_CLASS, start);
        let out: Vec<E> = update_day_night(&mut unit, &ROW, 1000, 0, &mut s);
        assert_eq!(DRAWS[0] % 250 + 25, 183);
        assert_eq!(
            out,
            [
                ev(slot::DAY_NIGHT, 1000 + 183),
                ObjectEffect::ChangeMode {
                    mode: mode::OPERATING,
                    changed: true
                },
                ev(slot::OPEN, 1000 + 0x0F + 1),
            ]
        );
        assert_eq!(unit.mode, mode::OPERATING);
        assert_eq!(s.0, DRAWS[0]);
    }
}

#[test]
fn random_cycle_object_in_another_mode_takes_no_draw_and_stops_its_timer() {
    let mut s = seed();
    let mut unit = object(RANDOM_CYCLE_CLASS, mode::OPERATING);
    let out: Vec<E> = update_day_night(&mut unit, &ROW, 1000, 2, &mut s);
    assert!(out.is_empty());
    assert_eq!((s.0, s.1), (0x1234_5678, 666));
}

#[test]
fn same_frame_random_cycle_objects_share_one_stream_in_dispatch_order() {
    let mut s = seed();
    let mut a = object(RANDOM_CYCLE_CLASS, mode::NEUTRAL);
    let mut b = object(RANDOM_CYCLE_CLASS, mode::OPENED);
    let out_a: Vec<E> = update_day_night(&mut a, &ROW, 500, 0, &mut s);
    let out_b: Vec<E> = update_day_night(&mut b, &ROW, 500, 0, &mut s);
    assert_eq!(out_a[0], ev(slot::DAY_NIGHT, 500 + 183));
    assert_eq!(out_b[0], ev(slot::DAY_NIGHT, 500 + 141));
    assert_eq!(DRAWS[1] % 250 + 25, 141);
    // Dispatching B first gives B the first draw.
    let mut s = seed();
    let mut a = object(RANDOM_CYCLE_CLASS, mode::NEUTRAL);
    let mut b = object(RANDOM_CYCLE_CLASS, mode::OPENED);
    let out_b: Vec<E> = update_day_night(&mut b, &ROW, 500, 0, &mut s);
    let out_a: Vec<E> = update_day_night(&mut a, &ROW, 500, 0, &mut s);
    assert_eq!(out_b[0], ev(slot::DAY_NIGHT, 500 + 183));
    assert_eq!(out_a[0], ev(slot::DAY_NIGHT, 500 + 141));
}

#[test]
fn ordinary_day_night_objects_follow_act_one_period_without_draws() {
    let cases: [(i32, i32, Vec<E>, i32); 7] = [
        (
            1,
            mode::NEUTRAL,
            vec![
                ObjectEffect::ChangeMode {
                    mode: mode::OPERATING,
                    changed: true,
                },
                ev(slot::OPEN, 10 + 16),
                ev(slot::DAY_NIGHT, 1010),
            ],
            mode::OPERATING,
        ),
        (3, mode::OPENED, vec![ev(slot::DAY_NIGHT, 1010)], mode::OPENED),
        (4, mode::NEUTRAL, vec![ev(slot::DAY_NIGHT, 610)], mode::NEUTRAL),
        (-1, mode::OPENED, vec![ev(slot::DAY_NIGHT, 610)], mode::OPENED),
        (
            0,
            mode::OPERATING,
            vec![
                ObjectEffect::ChangeMode {
                    mode: mode::NEUTRAL,
                    changed: true,
                },
                ev(slot::DAY_NIGHT, 1010),
            ],
            mode::NEUTRAL,
        ),
        (
            0,
            mode::OPENED,
            vec![
                ObjectEffect::ChangeMode {
                    mode: mode::NEUTRAL,
                    changed: true,
                },
                ev(slot::DAY_NIGHT, 1010),
            ],
            mode::NEUTRAL,
        ),
        (0, mode::NEUTRAL, vec![ev(slot::DAY_NIGHT, 1010)], mode::NEUTRAL),
    ];
    for (period, start, expected, end) in cases {
        let mut s = seed();
        let mut unit = object(34, start);
        let out: Vec<E> = update_day_night(&mut unit, &ROW, 10, period, &mut s);
        assert_eq!(out, expected, "period {period} mode {start}");
        assert_eq!(unit.mode, end);
        assert_eq!((s.0, s.1), (0x1234_5678, 666));
    }
}

#[test]
fn open_object_writes_opened_and_removes_collision_only_when_mode_two_has_none() {
    let mut unit = object(1, mode::OPERATING);
    let out: Vec<E> = open_object(&mut unit, &ROW);
    assert_eq!(out, [ObjectEffect::RemoveCollision]);
    assert_eq!(unit.mode, mode::OPENED);

    let solid = ObjectRow {
        opened_collision: true,
        ..ROW
    };
    let mut unit = object(1, mode::OPERATING);
    assert!(open_object::<u32>(&mut unit, &solid).is_empty());
    assert_eq!(unit.mode, mode::OPENED);

    for (start, row) in [
        (mode::NEUTRAL, ROW),
        (mode::OPENED, ROW),
        (
            mode::OPERATING,
            ObjectRow {
                has_opened_mode: false,
                ..ROW
            },
        ),
    ] {
        let mut unit = object(1, start);
        assert!(open_object::<u32>(&mut unit, &row).is_empty());
        assert_eq!(unit.mode, start);
    }
}

fn occupant(id: u32, player: bool, mode: i32, collision_distance: i32) -> RoomOccupant<u32> {
    RoomOccupant {
        id,
        player,
        mode,
        collision_distance,
    }
}

#[test]
fn trap_hits_live_players_in_reach_before_the_control_draw() {
    let room = [
        occupant(1, true, 1, 3),
        occupant(2, true, PLAYER_DEAD, 0),
        occupant(3, false, 1, 0),
        occupant(4, true, 2, 4),
        occupant(5, true, 0, -2),
    ];
    let mut s = seed();
    let mut unit = object(5, 1);
    let out = update_trap(&mut unit, &ROW, 200, &room, &mut s);
    assert_eq!(DRAWS[0] % 35 + 15, 43);
    assert_eq!(
        out,
        [
            ObjectEffect::CounterAttack { target: 1, arg: 1 },
            ObjectEffect::CounterAttack { target: 5, arg: 1 },
            ev(slot::TRAP, 243),
        ]
    );
    assert_eq!(unit.mode, 2);
    // A second firing continues the stream; a Neutral trap keeps its mode.
    let mut unit = object(5, 0);
    let out = update_trap::<u32>(&mut unit, &ROW, 300, &[], &mut s);
    assert_eq!(out, [ev(slot::TRAP, 300 + 16)]);
    assert_eq!(DRAWS[1] % 35 + 15, 16);
    assert_eq!(unit.mode, 0);
}

#[test]
fn floor_trap_proximity_cycle_arms_hits_and_resets() {
    let contact = [occupant(7, true, 1, 0), occupant(8, true, 3, -1), occupant(9, true, 1, 1)];
    let dead = [occupant(7, true, PLAYER_DEAD, 0), occupant(3, false, 1, 0)];

    // Idle without contact.
    let mut unit = object(10, mode::NEUTRAL);
    assert_eq!(update_proximity(&mut unit, &ROW, 25, &dead), [ev(slot::PROXIMITY, 40)]);
    assert_eq!(unit.shrine_id, 0);

    // Idle with two contacts: one arming sound per contact.
    let out = update_proximity(&mut unit, &ROW, 40, &contact);
    assert_eq!(
        out,
        [
            ObjectEffect::AttachSound { event: 13 },
            ObjectEffect::AttachSound { event: 13 },
            ev(slot::PROXIMITY, 65),
        ]
    );
    assert_eq!(unit.shrine_id, 1);

    // Armed with contacts: counter-attack each, fire.
    let out = update_proximity(&mut unit, &ROW, 65, &contact);
    assert_eq!(
        out,
        [
            ObjectEffect::CounterAttack { target: 7, arg: 0 },
            ObjectEffect::CounterAttack { target: 8, arg: 0 },
            ObjectEffect::ChangeMode {
                mode: mode::OPERATING,
                changed: true
            },
            ev(slot::PROXIMITY, 65 + 16),
        ]
    );
    assert_eq!((unit.shrine_id, unit.mode), (2, mode::OPERATING));

    // Fired: back to Neutral and idle.
    let out = update_proximity(&mut unit, &ROW, 81, &contact);
    assert_eq!(
        out,
        [
            ObjectEffect::ChangeMode {
                mode: mode::NEUTRAL,
                changed: true
            },
            ev(slot::PROXIMITY, 96),
        ]
    );
    assert_eq!((unit.shrine_id, unit.mode), (0, mode::NEUTRAL));

    // Armed without contact disarms and waits the operating delay.
    let mut unit = ObjectUnit {
        shrine_id: 1,
        ..object(10, mode::NEUTRAL)
    };
    assert_eq!(update_proximity(&mut unit, &ROW, 100, &dead), [ev(slot::PROXIMITY, 116)]);
    assert_eq!(unit.shrine_id, 0);

    // Fired while already Neutral keeps state 2.
    let mut unit = ObjectUnit {
        shrine_id: 2,
        ..object(10, mode::NEUTRAL)
    };
    assert_eq!(update_proximity(&mut unit, &ROW, 100, &contact), [ev(slot::PROXIMITY, 115)]);
    assert_eq!(unit.shrine_id, 2);
}

#[test]
fn shrine_deactivation_hover_expiry_and_red_portal_steps() {
    let shrine = ObjectRow { shrine: true, ..ROW };
    let mut unit = ObjectUnit {
        activating_player_guid: 9,
        ..object(2, mode::OPERATING)
    };
    assert_eq!(
        deactivate_shrine::<u32>(&mut unit, &shrine),
        [
            ObjectEffect::LinkUpdate { flag: UNITFLAG_DOUPDATE },
            ObjectEffect::ChangeMode {
                mode: mode::NEUTRAL,
                changed: true
            },
        ]
    );
    assert_eq!((unit.mode, unit.activating_player_guid), (mode::NEUTRAL, 0));
    let mut chest = ObjectUnit {
        activating_player_guid: 9,
        ..object(2, mode::OPERATING)
    };
    assert!(deactivate_shrine::<u32>(&mut chest, &ROW).is_empty());
    assert_eq!(chest.activating_player_guid, 9);

    assert!(update_hover_text_expiry::<u32>(None, 10).is_empty());
    assert_eq!(
        update_hover_text_expiry::<u32>(Some(10), 10),
        [ObjectEffect::FreeHoverText, ObjectEffect::LinkUpdate { flag: UNITFLAG_HASTXTMSG }]
    );
    assert_eq!(update_hover_text_expiry::<u32>(Some(11), 10), [ev(slot::HOVER_TEXT_EXPIRY, 11)]);
    // Unsigned comparison: a negative frame reads as a late frame.
    assert_eq!(
        update_hover_text_expiry::<u32>(Some(5), -1),
        [ObjectEffect::FreeHoverText, ObjectEffect::LinkUpdate { flag: UNITFLAG_HASTXTMSG }]
    );

    assert_eq!(red_portal_destination(111), 125);
    assert_eq!(red_portal_destination(112), 126);
    assert_eq!(red_portal_destination(108), 127);
    assert_eq!(
        red_portal_steps(112, true),
        [
            RedPortalStep::LinkPortal {
                destination: 126,
                source_level: 112
            },
            RedPortalStep::OrPortalFlags(3),
            RedPortalStep::HoldObjectRoom,
            RedPortalStep::HoldPortalRoom,
        ]
    );
    assert_eq!(red_portal_steps(1, false).len(), 3);
}
