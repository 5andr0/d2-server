//! `--prepared-den-cleared` and `--prepared-diablo-killed` simulate post-kill state in the
//! single-character host. It populates neither quest area, so arm the timers during placement
//! ingress for the `egress::quests` clock.
//!
//! An empty Den enters state 4 with completion notification armed. Grant the credited owner
//! JustCompleted and RewardAwaits unless already completed or awaiting a reward.
//!
//! The Diablo fixture starts after death notification and the 75000 ms save pass, with departure
//! pending. Require elapsed time strictly between 90000 and 95000 ms so the leave timer has yet to
//! fire.

use std::io;

use crate::egress::quests::{
    DenOfEvil, QUEST_DEN_OF_EVIL, QuestCallback, QuestControl, QuestFixture, STATE_COMPLETED,
    STATE_JUST_COMPLETED, STATE_REWARD_AWAITS, TerrorsEnd,
};

use super::CharacterAdmission;

/// Delay the Den completion notification by eight quest ticks.
const DEN_NOTIFY_DELAY: u32 = 8;
/// Check for departure one quest tick at a time.
const DIABLO_DELAY: u32 = 1;
const NOTIFY_MS: u32 = 90_000;
const LEAVE_MS: u32 = 95_000;

#[derive(Clone, Copy, Default)]
pub(super) struct QuestTimerFixture {
    den_cleared: bool,
    diablo_kill_elapsed_ms: Option<u32>,
}

impl QuestTimerFixture {
    fn is_empty(&self) -> bool {
        !self.den_cleared && self.diablo_kill_elapsed_ms.is_none()
    }
}

impl CharacterAdmission {
    pub(crate) fn configure_quest_timer_fixture(
        &mut self,
        den_cleared: bool,
        diablo_kill_elapsed_ms: Option<u32>,
    ) -> io::Result<()> {
        if self.egress_frames.is_none() || self.owner_room.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "quest timer fixtures require the egress frames and --prepared-room",
            ));
        }
        if let Some(elapsed) = diablo_kill_elapsed_ms
            && !(NOTIFY_MS < elapsed && elapsed < LEAVE_MS)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--prepared-diablo-killed requires an elapsed time between 90000 and 95000 ms",
            ));
        }
        self.quest_timers = QuestTimerFixture {
            den_cleared,
            diablo_kill_elapsed_ms,
        };
        Ok(())
    }

    /// The owner's current-difficulty record words after the stand-in kill callbacks.
    pub(super) fn quest_timer_record(&self, mut words: [u16; 48]) -> [u16; 48] {
        let den = &mut words[QUEST_DEN_OF_EVIL];
        if self.quest_timers.den_cleared && *den & (STATE_COMPLETED | STATE_REWARD_AWAITS) == 0 {
            *den |= STATE_JUST_COMPLETED | STATE_REWARD_AWAITS;
        }
        words
    }

    pub(super) fn quest_timer_fixture(&self) -> Option<QuestFixture> {
        let fixture = self.quest_timers;
        if fixture.is_empty() {
            return None;
        }
        let mut quests = QuestFixture {
            control: QuestControl {
                expansion: self.slot.save.is_expansion(),
                ..QuestControl::default()
            },
            ..QuestFixture::default()
        };
        if fixture.den_cleared {
            quests.control.den = Some(DenOfEvil {
                state: 4,
                // The kill announces state 4. The timer replaces the previous state before the
                // status writer reads it.
                state_prev: 4,
                packet_flags: 0,
                monsters_left: 0,
                notified_completion: true,
            });
            quests
                .armed
                .push((QuestCallback::DenNotifyCompletion, DEN_NOTIFY_DELAY));
        }
        if let Some(elapsed) = fixture.diablo_kill_elapsed_ms {
            quests.control.terrors_end = Some(TerrorsEnd {
                killed: true,
                kill_tick: 0,
                death_notified: true,
                need_leave_server: true,
                save_file_sent: true,
            });
            quests.diablo_kill_elapsed_ms = Some(elapsed);
            quests
                .armed
                .push((QuestCallback::QuitGameAfterDiablo, DIABLO_DELAY));
        }
        Some(quests)
    }
}
