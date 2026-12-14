use std::num::{NonZeroU32, NonZeroU64};

use d2_gs::d2gs_messages::{ServerMessage, s2c};

/// Confirmed mana and stamina for a prepared owner with neutral resource metadata.
#[derive(Clone, Copy)]
pub(super) struct OwnerVitals {
    mana: u16,
    stamina: u16,
}

impl OwnerVitals {
    pub(super) fn from_confirmed_q8(mana_q8: u32, stamina_q8: u32) -> Option<Self> {
        Some(Self {
            mana: whole_balance(mana_q8)?,
            stamina: whole_balance(stamina_q8)?,
        })
    }

    /// A settled authored path has reached its target and has zero coordinate offsets.
    pub(super) fn walk_verify(self, [x, y]: [u16; 2]) -> ServerMessage {
        ServerMessage::WalkVerify(s2c::WalkVerify {
            stamina: self.stamina,
            x,
            y,
            offset_x: 0,
            offset_y: 0,
            padding: false,
        })
    }

    /// Project a committed, nonterminal life change at a settled owner position.
    pub(super) fn after_life_change(
        self,
        previous_life_q8: u32,
        life_q8: u32,
        [x, y]: [u16; 2],
    ) -> Option<ServerMessage> {
        let previous_life = whole_balance(previous_life_q8)?;
        let life = whole_balance(life_q8)?;
        if previous_life == 0 || life == 0 || life == previous_life {
            return None;
        }
        Some(ServerMessage::Vitals(s2c::Vitals {
            life,
            mana: self.mana,
            stamina: self.stamina,
            x,
            y,
            offset_x: 0,
            offset_y: 0,
            padding: 0,
        }))
    }
}

/// Authored life added on the scalar owner's accepted clock.
#[derive(Clone, Copy)]
pub(super) struct PreparedOwnerLifeRecurrence {
    pub(super) first_delay: NonZeroU64,
    pub(super) period: NonZeroU64,
    pub(super) amount_q8: NonZeroU32,
}

impl PreparedOwnerLifeRecurrence {
    pub(super) fn attach(self, current_q8: u32, max_q8: u32) -> Option<OwnerLifeRecurrence> {
        if max_q8 == 0 || current_q8 > max_q8 {
            return None;
        }
        let deadline = (current_q8 != 0 && current_q8 < max_q8)
            .then_some(RecurrenceDeadline::First(self.first_delay));
        Some(OwnerLifeRecurrence {
            current_q8,
            max_q8,
            amount_q8: self.amount_q8,
            period: self.period,
            deadline,
        })
    }
}

enum RecurrenceDeadline {
    First(NonZeroU64),
    Due(u64),
}

/// The current and maximum Q8 life owned by one admitted placement.
pub(super) struct OwnerLifeRecurrence {
    pub(super) current_q8: u32,
    pub(super) max_q8: u32,
    amount_q8: NonZeroU32,
    period: NonZeroU64,
    deadline: Option<RecurrenceDeadline>,
}

impl OwnerLifeRecurrence {
    /// Commit one due change and return the previous life for status selection.
    pub(super) fn advance(&mut self, frame: u64) -> Option<u32> {
        match self.deadline.as_ref()? {
            RecurrenceDeadline::First(delay) => {
                self.deadline = frame.checked_add(delay.get()).map(RecurrenceDeadline::Due);
                return None;
            }
            RecurrenceDeadline::Due(deadline) if frame < *deadline => return None,
            RecurrenceDeadline::Due(_) => {}
        }

        let previous_q8 = self.current_q8;
        if previous_q8 == 0 || previous_q8 >= self.max_q8 {
            self.deadline = None;
            return None;
        }
        let remaining_q8 = self.max_q8 - previous_q8;
        // The capped amount is no larger than the difference to the checked max.
        self.current_q8 = previous_q8 + self.amount_q8.get().min(remaining_q8);
        self.deadline = if self.current_q8 < self.max_q8 {
            frame
                .checked_add(self.period.get())
                .map(RecurrenceDeadline::Due)
        } else {
            None
        };
        Some(previous_q8)
    }
}

/// A placement's pending authored notification on the scalar owner's accepted clock.
pub(super) struct IdleOwnerStatus {
    delay: NonZeroU64,
    first_frame: Option<u64>,
}

impl IdleOwnerStatus {
    pub(super) fn new(delay: NonZeroU64) -> Self {
        Self {
            delay,
            first_frame: None,
        }
    }

    pub(super) fn is_due(&mut self, frame: u64, settled: bool) -> bool {
        let origin = *self.first_frame.get_or_insert(frame);
        settled && frame - origin >= self.delay.get()
    }
}

fn whole_balance(value_q8: u32) -> Option<u16> {
    const FRACTION_MASK: u32 = 0xff;
    const MAX_WHOLE_BALANCE: u32 = 0x7fff;

    let whole = value_q8 >> 8;
    (value_q8 & FRACTION_MASK == 0 && whole <= MAX_WHOLE_BALANCE).then_some(whole as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_an_integral_committed_life_change_to_exact_vitals_bytes() {
        let vitals = OwnerVitals::from_confirmed_q8(17 << 8, 23 << 8).unwrap();
        let packet = vitals.after_life_change(7 << 8, 6 << 8, [99, 145]).unwrap();

        assert_eq!(
            packet,
            ServerMessage::Vitals(s2c::Vitals {
                life: 6,
                mana: 17,
                stamina: 23,
                x: 99,
                y: 145,
                offset_x: 0,
                offset_y: 0,
                padding: 0,
            }),
        );
        assert_eq!(
            packet.encode(),
            [
                0x95, 0x06, 0x80, 0x08, 0xc0, 0x05, 0x60, 0x0c, 0x20, 0x12, 0, 0, 0
            ],
        );
    }

    #[test]
    fn authored_idle_status_waits_for_a_settled_accepted_frame_across_u32_wrap() {
        let mut status = IdleOwnerStatus::new(NonZeroU64::new(2).unwrap());
        let origin = u64::from(u32::MAX) - 1;
        assert!(!status.is_due(origin, true));
        assert!(!status.is_due(origin + 1, true));
        assert!(!status.is_due(origin + 2, false));
        assert!(status.is_due(origin + 3, true));

        let vitals = OwnerVitals::from_confirmed_q8(17 << 8, 23 << 8).unwrap();
        let packet = vitals.walk_verify([97, 145]);
        assert_eq!(
            packet,
            ServerMessage::WalkVerify(s2c::WalkVerify {
                stamina: 23,
                x: 97,
                y: 145,
                offset_x: 0,
                offset_y: 0,
                padding: false,
            }),
        );
        assert_eq!(
            packet.encode(),
            [0x96, 0x17, 0x80, 0x30, 0x80, 0x48, 0, 0, 0]
        );
    }

    #[test]
    fn rejects_fractional_and_truncated_resource_balances() {
        assert!(OwnerVitals::from_confirmed_q8(0, 0x7fff << 8).is_some());
        assert!(OwnerVitals::from_confirmed_q8(1, 0).is_none());
        assert!(OwnerVitals::from_confirmed_q8(0, 0x7fff_01).is_none());
        assert!(OwnerVitals::from_confirmed_q8(0x8000 << 8, 0).is_none());
        assert!(OwnerVitals::from_confirmed_q8(0, 0x8000 << 8).is_none());
    }

    #[test]
    fn skips_equal_fractional_and_terminal_life_values() {
        let vitals = OwnerVitals::from_confirmed_q8(0, 0).unwrap();
        for (previous, current) in [
            (0x700, 0x700),
            (0x701, 0x600),
            (0x700, 0x601),
            (0x700, 0),
            (0, 0x600),
        ] {
            assert!(
                vitals
                    .after_life_change(previous, current, [99, 145])
                    .is_none()
            );
        }
    }
}
