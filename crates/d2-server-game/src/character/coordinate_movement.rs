use std::num::NonZeroU32;

use d2_gs::{d2gs::Position, d2gs_messages::s2c};

use super::bootstrap::PLAYER_UNIT_TYPE;

/// Track the last accepted coordinate per player generation. Stamp it before checking interrupts,
/// paths, collision or mode.
#[derive(Default)]
pub(super) struct CoordinateMovement {
    last_in_range_frame: u32,
}

impl CoordinateMovement {
    /// Validate the location shared by the typed walk and run handlers. The
    /// caller keeps the original command for mode dispatch on success.
    pub(super) fn validate(
        &mut self,
        frame: u32,
        unit_id: NonZeroU32,
        [x, y]: [u16; 2],
        target: Position,
    ) -> Result<(), Option<s2c::Reassign>> {
        // Zero-extend both subtile coordinates before 32-bit subtraction.
        let dx = i32::from(x) - i32::from(target.x);
        let dy = i32::from(y) - i32::from(target.y);
        if dx.abs() <= 50 && dy.abs() <= 50 {
            self.last_in_range_frame = frame;
            return Ok(());
        }

        let elapsed = frame.wrapping_sub(self.last_in_range_frame) as i32;
        Err((elapsed > 25).then(|| s2c::Reassign {
            unit_type: PLAYER_UNIT_TYPE,
            unit_id: unit_id.get(),
            x,
            y,
            reassign: 1,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use d2_gs::d2gs_messages::ServerMessage;

    const OWNER: NonZeroU32 = NonZeroU32::new(0x1234_5678).unwrap();

    #[test]
    fn both_axes_use_the_inclusive_32_bit_range() {
        for (origin, [x, y], accepted) in [
            ([32750, 65535], [32800, 65485], true),
            ([32750, 65535], [32801, 65485], false),
            ([32800, 65485], [32749, 65535], false),
            ([32800, 65485], [32750, 65535], true),
            ([1, 200], [1, 149], false),
            ([1, 200], [1, 251], false),
            ([0, 0], [65535, 0], false),
            ([65535, 0], [0, 0], false),
            ([0, 65535], [0, 0], false),
            ([0, 0], [0, 0], true),
        ] {
            let result =
                CoordinateMovement::default().validate(0, OWNER, origin, Position { x, y });
            assert_eq!(result, if accepted { Ok(()) } else { Err(None) });
        }
    }

    #[test]
    fn only_in_range_commands_stamp_and_each_late_rejection_reassigns_the_owner() {
        let mut state = CoordinateMovement::default();
        let origin = [0x100, 0x200];
        let outside = Position { x: 0x133, y: 0x200 };
        let inside = Position { x: 0x132, y: 0x232 };
        let correction = [0x15, 0, 0x78, 0x56, 0x34, 0x12, 0, 1, 0, 2, 1];
        for (frame, target, accepted, expected) in [
            (25, outside, false, None),
            (26, outside, false, Some(correction)),
            (26, outside, false, Some(correction)),
            (26, inside, true, None),
            (26, outside, false, None),
            (51, outside, false, None),
            (52, outside, false, Some(correction)),
            (52, inside, true, None),
        ] {
            let result = state.validate(frame, OWNER, origin, target);
            assert_eq!(result.is_ok(), accepted);
            let bytes = result
                .err()
                .flatten()
                .map(|packet| ServerMessage::Reassign(packet).encode());
            assert_eq!(
                bytes.as_deref(),
                expected.as_ref().map(|bytes| bytes.as_slice())
            );
        }
    }

    #[test]
    fn correction_uses_signed_wrapping_game_frame_difference() {
        let origin = [100, 200];
        let mut state = CoordinateMovement::default();
        state
            .validate(0xffff_fff0, OWNER, origin, Position { x: 100, y: 200 })
            .unwrap();
        let outside = Position { x: 151, y: 200 };
        for (frame, correct) in [
            (9, false),           // elapsed 25 after wrap
            (10, true),           // elapsed 26 after wrap
            (0x7fff_ffef, true),  // i32::MAX
            (0x7fff_fff0, false), // i32::MIN
            (0xffff_ffef, false), // -1
        ] {
            assert_eq!(
                state
                    .validate(frame, OWNER, origin, outside)
                    .unwrap_err()
                    .is_some(),
                correct
            );
        }
    }
}
