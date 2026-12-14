//! Den of Evil completion and Terror's End post-kill timers share `crate::quest::clock`.
//! Advance the clock every 20 frames after unit updates and pending room deletions. A timer
//! fires when its unsigned deadline is strictly below the new tick. A callback returning true
//! removes it. Returning false reschedules it at `tick + timeout`. Callbacks visit the player table
//! regardless of adjacency or party.
//!
//! Fixtures supply the kill state and timers. Other quest callbacks, interaction cancellation,
//! spawn retries, forced departure and the fortress load for newly completed records are
//! unsupported. The post-kill timer can request a save transfer, but the host must perform it.

use super::{
    Halt,
    frame::{Game, player_unit_order},
};
use crate::quest::clock::{self, ClockTimer, QuestClock};

/// Quest record indices used by these timers.
pub const QUEST_DEN_OF_EVIL: usize = 1;
pub const QUEST_TERRORS_END: usize = 26;

/// State bits within a quest record word.
pub const STATE_COMPLETED: u16 = 1 << 0;
pub const STATE_REWARD_AWAITS: u16 = 1 << 1;
pub const STATE_JUST_COMPLETED: u16 = 1 << 13;
pub const STATE_CANNOT_COMPLETE: u16 = 1 << 14;
pub const STATE_FINISHED_IN_PREVIOUS_GAME: u16 = 1 << 15;

/// Quest numbers sent in 0x5D and 0x50.
const INTERNAL_DEN_OF_EVIL: u8 = 1;
const INTERNAL_TERRORS_END: u8 = 0x17;
/// Zero-based index of Act I.
const ACT_I: u8 = 0;

/// Millisecond thresholds relative to the kill tick.
const SAVE_FILE_MS: u32 = 75_000;
const NOTIFY_MS: u32 = 90_000;
const LEAVE_MS: u32 = 95_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestCallback {
    /// Notify players of Den of Evil completion.
    DenNotifyCompletion,
    /// Process post-kill notifications and departure.
    QuitGameAfterDiablo,
}

/// One callback scheduled on the shared quest clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuestTimer {
    pub callback: QuestCallback,
    /// The clock must advance past this tick to fire.
    pub deadline: u32,
    /// Delay in quest ticks when rescheduling.
    pub timeout: u32,
}

impl ClockTimer for QuestTimer {
    fn deadline(&self) -> u32 {
        self.deadline
    }

    fn set_deadline(&mut self, deadline: u32) {
        self.deadline = deadline;
    }

    fn timeout(&self) -> u32 {
        self.timeout
    }
}

/// Den of Evil state used for completion and quest updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DenOfEvil {
    /// Current quest state.
    pub state: u8,
    /// State before the latest transition.
    pub state_prev: u8,
    /// Flags sent with quest status.
    pub packet_flags: u8,
    /// Monsters still required for completion.
    pub monsters_left: u32,
    /// Whether completion has already been announced.
    pub notified_completion: bool,
}

impl DenOfEvil {
    /// State threshold used for the quest log display.
    const INIT_NO: u8 = 4;
}

/// Terror's End state after the kill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrorsEnd {
    /// Whether Diablo has died.
    pub killed: bool,
    /// Millisecond tick recorded at death.
    pub kill_tick: u32,
    /// Whether players have received the death notification.
    pub death_notified: bool,
    /// Pending request to leave the server.
    pub need_leave_server: bool,
    /// Prevent duplicate save requests across timer passes.
    pub save_file_sent: bool,
}

/// Shared quest clock, pending callbacks and quest state.
#[derive(Clone, Debug, Default)]
pub struct QuestControl {
    /// Quest ticks elapsed, one per 20 frames.
    pub tick: u32,
    /// Scheduled timers in list order, newest insertion first.
    pub timers: Vec<QuestTimer>,
    pub den: Option<DenOfEvil>,
    pub terrors_end: Option<TerrorsEnd>,
    /// Whether the game uses expansion rules.
    pub expansion: bool,
    /// A post-kill timer requested a save transfer from the host.
    pub save_file_requested: bool,
}

impl QuestControl {
    /// The quest tick after the passes of frames `1..frame`: one per multiple of 20.
    pub fn tick_before_frame(frame: u32) -> u32 {
        frame.wrapping_sub(1) / super::frame::QUEST_TIMER_FRAMES
    }

    /// Prepend a timer with deadline `tick + timeout`.
    pub fn add_timer(&mut self, callback: QuestCallback, timeout: u32) {
        self.timers.insert(
            0,
            QuestTimer {
                callback,
                deadline: clock::deadline(self.tick, timeout),
                timeout,
            },
        );
    }
}

/// Quest state an application installs when the player is placed, standing in for the kill
/// callbacks this server does not run.
#[derive(Clone, Debug, Default)]
pub struct QuestFixture {
    pub control: QuestControl,
    /// Timers added during placement before the frame advances the quest clock.
    pub armed: Vec<(QuestCallback, u32)>,
    /// Milliseconds since the kill at the end of the placement frame.
    pub diablo_kill_elapsed_ms: Option<u32>,
}

/// Run [`clock::process`] with the current millisecond tick for the post-kill callback.
pub fn process_quest_timers(game: &mut Game, now_ms: u32) -> Result<(), Halt> {
    clock::process(&mut TimerPass { game, now_ms })
}

/// One [`process_quest_timers`] pass.
struct TimerPass<'a> {
    game: &'a mut Game,
    now_ms: u32,
}

impl QuestClock for TimerPass<'_> {
    type Timer = QuestTimer;
    type Error = Halt;

    fn tick(&self) -> u32 {
        self.game.quests.tick
    }

    fn set_tick(&mut self, tick: u32) {
        self.game.quests.tick = tick;
    }

    fn timers(&mut self) -> &mut Vec<QuestTimer> {
        &mut self.game.quests.timers
    }

    fn fire(&mut self, timer: QuestTimer) -> Result<bool, Halt> {
        match timer.callback {
            QuestCallback::DenNotifyCompletion => den_notify_completion(self.game),
            QuestCallback::QuitGameAfterDiablo => quit_game_after_diablo(self.game, self.now_ms),
        }
    }
}

/// Remove the completion timer even if the quest has already left state 4.
fn den_notify_completion(game: &mut Game) -> Result<bool, Halt> {
    let den = game
        .quests
        .den
        .as_mut()
        .ok_or(Halt("Quest01TimerNotifyCompletion without A1Q1 data"))?;
    let broadcast = den.state == 4;
    if broadcast {
        den.packet_flags = 0;
        // Newly completed records display state 5 in the broadcast.
        den.state_prev = 5;
    }
    if broadcast {
        for player in player_unit_order(game) {
            mark_complete_quest(game, player);
        }
    }
    if let Some(den) = game.quests.den.as_mut() {
        den.notified_completion = false;
    }
    Ok(true)
}

fn record_word(game: &Game, player: usize, quest: usize) -> u16 {
    game.clients[player]
        .quest_record
        .get(quest)
        .copied()
        .unwrap_or(0)
}

/// Mark completion before sending the player a quest update.
fn mark_complete_quest(game: &mut Game, player: usize) {
    let word = record_word(game, player, QUEST_DEN_OF_EVIL);
    let resolved = word & (STATE_COMPLETED | STATE_FINISHED_IN_PREVIOUS_GAME) != 0
        && word & (STATE_JUST_COMPLETED | STATE_CANNOT_COMPLETE) == 0;
    if resolved {
        return;
    }
    let Some(den) = game.quests.den else {
        return;
    };
    let client = &mut game.clients[player];
    // The unit needs a room whose level is in the quest's act.
    if client.room.is_none() || client.level_act != Some(ACT_I) {
        return;
    }
    let status = den_display_state(&den, word);
    let extra = den.monsters_left as u16;
    let packet = quest_state(INTERNAL_DEN_OF_EVIL, den.packet_flags, status, extra);
    client.queue_packet(&packet);
}

/// Compute the Den of Evil quest log display state.
fn den_display_state(den: &DenOfEvil, word: u16) -> u8 {
    let cannot_complete = word & STATE_CANNOT_COMPLETE != 0;
    if den.state >= DenOfEvil::INIT_NO {
        if word & STATE_JUST_COMPLETED != 0 {
            den.state_prev
        } else {
            0x0c
        }
    } else if cannot_complete {
        0x0c
    } else {
        den.state_prev
    }
}

/// Six-byte quest state packet (0x5D).
pub fn quest_state(quest: u8, flags: u8, status: u8, extra: u16) -> Vec<u8> {
    let [lo, hi] = extra.to_le_bytes();
    vec![0x5d, quest, flags, status, lo, hi]
}

/// On entry, send 0x50 with message type 0x17. Zero the twelve unspecified trailing bytes.
pub fn terrors_end_quest_special() -> Vec<u8> {
    let mut packet = vec![0x50, INTERNAL_TERRORS_END, 0x00];
    packet.resize(15, 0);
    packet
}

/// Handle the post-kill timer. Spawn retries are never armed here.
fn quit_game_after_diablo(game: &mut Game, now_ms: u32) -> Result<bool, Halt> {
    let expansion = game.quests.expansion;
    let state = game
        .quests
        .terrors_end
        .as_mut()
        .ok_or(Halt("QuitGameAfterDia without A4Q2 data"))?;
    if !state.killed {
        return Ok(true);
    }
    if state.need_leave_server && state.kill_tick.wrapping_add(LEAVE_MS) < now_ms {
        return Err(Halt("QuitGameAfterDia leave branch is not modelled"));
    }
    if state.kill_tick.wrapping_add(NOTIFY_MS) < now_ms {
        if state.death_notified {
            if !expansion {
                for player in player_unit_order(game) {
                    player_enter_game(game, player)?;
                }
            }
            if let Some(state) = game.quests.terrors_end.as_mut() {
                state.death_notified = false;
            }
        }
    } else if state.kill_tick.wrapping_add(SAVE_FILE_MS) < now_ms && !state.save_file_sent {
        // Mark the save as sent and request its transfer from the host.
        state.save_file_sent = true;
        game.quests.save_file_requested = true;
    }
    Ok(false)
}

/// Handle entry into Terror's End for a player without an active interaction.
fn player_enter_game(game: &mut Game, player: usize) -> Result<(), Halt> {
    if record_word(game, player, QUEST_TERRORS_END) & STATE_JUST_COMPLETED != 0 {
        return Err(Halt(
            "Quest27PlayerEnterGame Pandemonium Fortress InitLevel is not modelled",
        ));
    }
    let packet = terrors_end_quest_special();
    game.clients[player].queue_packet(&packet);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egress::frame::Client;

    fn player(record: &[(usize, u16)]) -> Client {
        let mut quest_record = vec![0; 48];
        for &(quest, word) in record {
            quest_record[quest] = word;
        }
        Client {
            guid: 1,
            unit: Some(Default::default()),
            room: Some(0),
            level_act: Some(ACT_I),
            quest_record,
            ..Client::default()
        }
    }

    fn drained(game: &mut Game) -> Vec<u8> {
        let mut bytes = Vec::new();
        for client in &mut game.clients {
            bytes.extend(std::mem::take(&mut client.queue).chain().concat());
        }
        bytes
    }

    fn cleared_den() -> DenOfEvil {
        DenOfEvil {
            state: 4,
            state_prev: 1,
            packet_flags: 0x20,
            monsters_left: 0,
            notified_completion: true,
        }
    }

    /// A delay of 8 at tick T first satisfies `T + 8 < tick` at T + 9.
    #[test]
    fn den_timer_fires_on_the_ninth_pass_and_frees_itself() {
        let mut game = Game::default();
        game.clients = vec![player(&[(QUEST_DEN_OF_EVIL, STATE_JUST_COMPLETED)])];
        game.quests.tick = 7;
        game.quests.den = Some(cleared_den());
        game.quests.add_timer(QuestCallback::DenNotifyCompletion, 8);
        assert_eq!(game.quests.timers[0].deadline, 15);
        for _ in 0..8 {
            process_quest_timers(&mut game, 0).unwrap();
            assert!(drained(&mut game).is_empty());
        }
        process_quest_timers(&mut game, 0).unwrap();
        assert_eq!(game.quests.tick, 16);
        assert_eq!(drained(&mut game), [0x5d, 1, 0, 5, 0, 0]);
        let den = game.quests.den.unwrap();
        assert_eq!((den.state, den.state_prev, den.packet_flags), (4, 5, 0));
        assert!(!den.notified_completion);
        assert!(game.quests.timers.is_empty());
    }

    #[test]
    fn den_status_follows_the_record_gate_and_display_state() {
        let cases: [(u16, Option<u8>); 5] = [
            (STATE_JUST_COMPLETED, Some(5)),
            // At or above the initial state threshold, a record without the completion bit
            // gives 0x0C.
            (0, Some(0x0c)),
            (STATE_CANNOT_COMPLETE, Some(0x0c)),
            // Resolved records are skipped.
            (STATE_COMPLETED, None),
            (STATE_FINISHED_IN_PREVIOUS_GAME | STATE_REWARD_AWAITS, None),
        ];
        for (word, status) in cases {
            let mut game = Game::default();
            game.clients = vec![player(&[(QUEST_DEN_OF_EVIL, word)])];
            game.quests.den = Some(DenOfEvil {
                monsters_left: 0x0102,
                ..cleared_den()
            });
            game.quests.add_timer(QuestCallback::DenNotifyCompletion, 0);
            process_quest_timers(&mut game, 0).unwrap();
            let expected = status.map_or(Vec::new(), |status| vec![0x5d, 1, 0, status, 2, 1]);
            assert_eq!(drained(&mut game), expected, "record {word:#06x}");
        }
    }

    #[test]
    fn den_timer_skips_wrong_act_unplaced_and_changed_state() {
        let mut game = Game::default();
        let mut other_act = player(&[(QUEST_DEN_OF_EVIL, STATE_JUST_COMPLETED)]);
        other_act.level_act = Some(1);
        let mut unplaced = player(&[(QUEST_DEN_OF_EVIL, STATE_JUST_COMPLETED)]);
        unplaced.guid = 2;
        unplaced.room = None;
        game.clients = vec![other_act, unplaced];
        game.quests.den = Some(cleared_den());
        game.quests.add_timer(QuestCallback::DenNotifyCompletion, 0);
        process_quest_timers(&mut game, 0).unwrap();
        assert!(drained(&mut game).is_empty());
        assert_eq!(game.quests.den.unwrap().state_prev, 5);

        // A state other than 4 keeps the previous state and still frees the timer.
        game.quests.den = Some(DenOfEvil {
            state: 5,
            ..cleared_den()
        });
        game.clients[0].level_act = Some(ACT_I);
        game.quests.add_timer(QuestCallback::DenNotifyCompletion, 0);
        process_quest_timers(&mut game, 0).unwrap();
        assert!(drained(&mut game).is_empty());
        let den = game.quests.den.unwrap();
        assert_eq!((den.state_prev, den.packet_flags, den.notified_completion), (1, 0x20, false));
        assert!(game.quests.timers.is_empty());
    }

    #[test]
    fn equal_deadlines_run_latest_registration_first_and_zero_rearms() {
        let mut game = Game::default();
        game.clients = vec![player(&[(QUEST_DEN_OF_EVIL, STATE_JUST_COMPLETED)])];
        game.quests.den = Some(cleared_den());
        game.quests.terrors_end = Some(TerrorsEnd {
            killed: true,
            kill_tick: 0,
            death_notified: true,
            need_leave_server: false,
            save_file_sent: false,
        });
        game.quests.add_timer(QuestCallback::DenNotifyCompletion, 1);
        game.quests.add_timer(QuestCallback::QuitGameAfterDiablo, 1);
        process_quest_timers(&mut game, 90_001).unwrap();
        assert!(drained(&mut game).is_empty());
        process_quest_timers(&mut game, 90_001).unwrap();
        let mut expected = terrors_end_quest_special();
        expected.extend([0x5d, 1, 0, 5, 0, 0]);
        assert_eq!(drained(&mut game), expected);
        // The callback consumed the latch and returned false to reschedule at timeout + tick.
        assert_eq!(
            game.quests.timers,
            [QuestTimer {
                callback: QuestCallback::QuitGameAfterDiablo,
                deadline: 3,
                timeout: 1,
            }]
        );
        for _ in 0..4 {
            process_quest_timers(&mut game, 200_000).unwrap();
        }
        assert!(drained(&mut game).is_empty());
    }

    #[test]
    fn diablo_latch_uses_strict_unsigned_wall_comparison_and_expansion_consumes_silently() {
        let armed = TerrorsEnd {
            killed: true,
            kill_tick: u32::MAX - 10_000,
            death_notified: true,
            need_leave_server: false,
            save_file_sent: false,
        };
        // kill + 90000 wraps to 79999: exactly equal is not due, one later is.
        for (now, sent) in [(79_999, false), (80_000, true)] {
            let mut game = Game::default();
            game.clients = vec![player(&[])];
            game.quests.terrors_end = Some(armed);
            game.quests.add_timer(QuestCallback::QuitGameAfterDiablo, 0);
            let result = process_quest_timers(&mut game, now);
            if sent {
                result.unwrap();
                assert_eq!(drained(&mut game), terrors_end_quest_special());
            } else {
                // Between 75000 and 90000 ms the timer requests a save transfer.
                result.unwrap();
                assert!(game.quests.save_file_requested);
                assert!(game.quests.terrors_end.unwrap().save_file_sent);
            }
        }
        let mut game = Game::default();
        game.clients = vec![player(&[])];
        game.quests.expansion = true;
        game.quests.terrors_end = Some(armed);
        game.quests.add_timer(QuestCallback::QuitGameAfterDiablo, 0);
        process_quest_timers(&mut game, 80_000).unwrap();
        assert!(drained(&mut game).is_empty());
        assert!(!game.quests.terrors_end.unwrap().death_notified);
        // A newly completed record would require loading the Pandemonium Fortress.
        let mut game = Game::default();
        game.clients = vec![player(&[(QUEST_TERRORS_END, STATE_JUST_COMPLETED)])];
        game.quests.terrors_end = Some(armed);
        game.quests.add_timer(QuestCallback::QuitGameAfterDiablo, 0);
        assert!(process_quest_timers(&mut game, 80_000).is_err());
    }

    #[test]
    fn tick_rollover_remaps_stored_deadlines() {
        // Deadline (u32::MAX - 1) + 3 wraps to 1; the pass that reaches tick -1 remaps it to
        // -1 - 1 = u32::MAX - 1, which is below the tick: due on that pass.
        let mut game = Game::default();
        game.clients = vec![player(&[(QUEST_DEN_OF_EVIL, STATE_JUST_COMPLETED)])];
        game.quests.tick = u32::MAX - 1;
        game.quests.den = Some(cleared_den());
        game.quests.add_timer(QuestCallback::DenNotifyCompletion, 3);
        assert_eq!(game.quests.timers[0].deadline, 1);
        process_quest_timers(&mut game, 0).unwrap();
        assert_eq!(game.quests.tick, u32::MAX);
        assert!(game.quests.timers.is_empty());
        assert_eq!(drained(&mut game), [0x5d, 1, 0, 5, 0, 0]);

        // A wrapped deadline of 0 becomes -1 and is never below any later tick.
        let mut game = Game::default();
        game.quests.tick = u32::MAX - 1;
        game.quests.den = Some(cleared_den());
        game.quests.add_timer(QuestCallback::DenNotifyCompletion, 2);
        for _ in 0..3 {
            process_quest_timers(&mut game, 0).unwrap();
        }
        assert_eq!(game.quests.tick, 1);
        assert_eq!(game.quests.timers[0].deadline, u32::MAX);
    }

    #[test]
    fn quest_tick_counts_earlier_multiples_of_twenty() {
        assert_eq!(QuestControl::tick_before_frame(1), 0);
        assert_eq!(QuestControl::tick_before_frame(20), 0);
        assert_eq!(QuestControl::tick_before_frame(21), 1);
        assert_eq!(QuestControl::tick_before_frame(41), 2);
    }
}
