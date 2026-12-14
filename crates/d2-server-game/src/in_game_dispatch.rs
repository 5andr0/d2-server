//! Dispatch for in-game client IDs 0x00 through 0x66. Unsized frames pause the stream. Invalid
//! frames disconnect and ban the client. Drain setup packets first, then gameplay, then system
//! control.
//!
//! Log and drop gameplay outside a game. Otherwise refresh the client's timeout before checking
//! for a controlled player and applying the handler gate. Handler return codes are ignored.
//! JoinGame links a neutral player during save loading, so commands can reach a roomless player
//! before JoinAct.

use d2_gs::d2gs_messages::{FrameLen, c2s_frame_len};

/// First setup id (mode 0); lower ids are in-game (mode 1).
pub const FIRST_SETUP_ID: u8 = 0x67;

/// Effect of the handler in a dispatch slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    /// The slot has no function.
    Null,
    /// Always report invalid parameters.
    BadParams,
    /// The function only returns a status without touching game state.
    Ok,
    /// The function reads the packet and can change game state or send packets.
    Work,
}

/// Player state required before dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// 0x14, 0x15, 0x3C, 0x43 and 0x66 always reach the handler.
    Always,
    /// 0x41 needs the player in mode Dead.
    Dead,
    /// Check without interrupting the current mode. Refuse only uninterruptible players and
    /// those in Death or Dead mode.
    Interruptible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// Connected, no JoinGame accepted: the client is in no game.
    BeforeLogon,
    /// JoinGame accepted and the save loaded, JoinAct not yet handled.
    Admitted,
    /// JoinAct handled: the player is in a room.
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// The classifier cannot size the id: the stream stops until the receive buffer is full.
    Wedge,
    /// The client is in no game: logged and dropped.
    Dropped,
    /// Refresh the client timeout, then run the handler if `gate` passes. [`Body::BadParams`]
    /// and [`Body::Ok`] have no additional effect on the player.
    Handle { gate: Gate, body: Body },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Handler name, empty for an unused slot.
    pub handler: &'static str,
    pub body: Body,
}

const fn entry(handler: &'static str, body: Body) -> Entry {
    Entry { handler, body }
}

/// Dispatch entries indexed by in-game packet ID.
pub const IN_GAME: [Entry; FIRST_SETUP_ID as usize] = [
    entry("", Body::Null), // 0x00
    entry("Command01WalkToLocation", Body::Work), // 0x01
    entry("Command02WalkToEntity", Body::Work), // 0x02
    entry("Command03RunToLocation", Body::Work), // 0x03
    entry("Command04RunToEntity", Body::Work), // 0x04
    entry("Command05LeftSkillOnLocation", Body::Work), // 0x05
    entry("Command06LeftSkillOnEntity", Body::Work), // 0x06
    entry("Command07LeftSkillOnEntityEx", Body::Work), // 0x07
    entry("Command08LeftSkillOnLocationEx", Body::Work), // 0x08
    entry("Command09CheckRangeThenLeftSkillOnEntity", Body::Work), // 0x09
    entry("Command0ALeftSkillOnEntityEx3", Body::Work), // 0x0a
    entry("Command0BKeepalive", Body::Ok), // 0x0b
    entry("Command0CRightSkillOnLocation", Body::Work), // 0x0c
    entry("Command0DRightSkillOnEntity", Body::Work), // 0x0d
    entry("Command0ERightSkillOnEntityEx", Body::Work), // 0x0e
    entry("Command0FRightSkillOnLocationEx", Body::Work), // 0x0f
    entry("Command10CheckRangeThenRightSkillOnEntity", Body::Work), // 0x10
    entry("Command11RightSkillOnEntityEx3", Body::Work), // 0x11
    entry("Command12CancelChanneledSkill", Body::Work), // 0x12
    entry("Command13InteractWithEntity", Body::Work), // 0x13
    entry("Command14OverheadMessage", Body::Work), // 0x14
    entry("Command15ChatMessage", Body::Work), // 0x15
    entry("Command16InteractWithEntityEx", Body::Work), // 0x16
    entry("Command17DropItem", Body::Work), // 0x17
    entry("Command18ItemToInventory", Body::Work), // 0x18
    entry("Command19PickUpToCursor", Body::Work), // 0x19
    entry("Command1AEquipItem", Body::Work), // 0x1a
    entry("Command1BEquipToSwapSlot", Body::Work), // 0x1b
    entry("Command1CUnequipToCursor", Body::Work), // 0x1c
    entry("Command1DSwapBodyItem", Body::Work), // 0x1d
    entry("Command1EEquipToWeaponSwap", Body::Work), // 0x1e
    entry("Command1FSwapCursorAndGridItem", Body::Work), // 0x1f
    entry("Command20UseItemAtLocation", Body::Work), // 0x20
    entry("Command21MergeStackables", Body::Work), // 0x21
    // Validation can reject the target or parameters. Removing a stack item has no effect.
    entry("Command22RemoveStackItem", Body::Ok), // 0x22
    entry("Command23ItemToBelt", Body::Work), // 0x23
    entry("Command24ItemFromBelt", Body::Work), // 0x24
    entry("Command25SwapBeltItem", Body::Work), // 0x25
    entry("Command26UseItemAtPlayerCoords", Body::Work), // 0x26
    entry("Command27UseItemOnItem", Body::Work), // 0x27
    entry("Command28SocketItem", Body::Work), // 0x28
    entry("Command29ScrollIntoBook", Body::Work), // 0x29
    entry("Command2AItemToCube", Body::Work), // 0x2a
    entry("", Body::Null), // 0x2b
    entry("Command2CReturnBadParams", Body::BadParams), // 0x2c
    entry("Command2DReturnBadParams", Body::BadParams), // 0x2d
    entry("Command2EReturnOk", Body::Ok), // 0x2e
    entry("Command2FNpcInteract", Body::Work), // 0x2f
    entry("Command30NpcCancelDialog", Body::Work), // 0x30
    entry("Command31NpcGossip", Body::Work), // 0x31
    entry("Command32NpcBuyConfirm", Body::Work), // 0x32
    entry("Command33NpcSell", Body::Work), // 0x33
    entry("Command34CainIdentify", Body::Work), // 0x34
    entry("Command35NpcRepair", Body::Work), // 0x35
    entry("Command36HireMerc", Body::Work), // 0x36
    entry("Command37GambleConfirm", Body::Work), // 0x37
    entry("Command38NpcMenuSelect", Body::Work), // 0x38
    entry("Command39ReturnBadParams", Body::BadParams), // 0x39
    entry("Command3AAllocStatPoint", Body::Work), // 0x3a
    entry("Command3BAllocSkillPoint", Body::Work), // 0x3b
    entry("Command3CSelectSkill", Body::Work), // 0x3c
    entry("Command3DActivateObject", Body::Work), // 0x3d
    entry("Command3EQuestItemPickup", Body::Work), // 0x3e
    entry("Command3FPlayEmote", Body::Work), // 0x3f
    entry("Command40RefreshQuestData", Body::Work), // 0x40
    entry("Command41Resurrect", Body::Work), // 0x41
    entry("Command42StaffInOrifice1", Body::Ok), // 0x42
    entry("Command43StaffInOrifice2", Body::Ok), // 0x43
    entry("Command44StaffInOrifice", Body::Work), // 0x44
    entry("Command45Unused", Body::BadParams), // 0x45
    entry("Command46NpcInteractMerc", Body::Work), // 0x46
    entry("Command47CommandMercenary", Body::Work), // 0x47
    entry("Command48CutsceneOver", Body::Work), // 0x48
    entry("Command49TakeWaypoint", Body::Work), // 0x49
    entry("", Body::Null), // 0x4a
    entry("Command4BForceUnitUpdate", Body::Work), // 0x4b
    entry("Command4CTransmogrifyItem2", Body::Work), // 0x4c
    entry("Command4DResetNpcIntroFlag", Body::Work), // 0x4d
    entry("", Body::Null), // 0x4e
    entry("Command4FClickButton", Body::Work), // 0x4f
    entry("Command50DropGold", Body::Work), // 0x50
    entry("Command51SetHotkey", Body::Work), // 0x51
    entry("Command52Unused", Body::BadParams), // 0x52
    entry("Command53StartRunning", Body::Work), // 0x53
    entry("Command54StopRunning", Body::Work), // 0x54
    entry("", Body::Null), // 0x55
    entry("", Body::Null), // 0x56
    entry("", Body::Null), // 0x57
    entry("Command58MarkQuestDone", Body::Work), // 0x58
    entry("Command59CommandNPC", Body::Work), // 0x59
    entry("", Body::Null), // 0x5a
    entry("", Body::Null), // 0x5b
    entry("", Body::Null), // 0x5c
    entry("Command5DPartyScreenToggle", Body::Work), // 0x5d
    entry("Command5EPartyScreenAction", Body::Work), // 0x5e
    entry("Command5FSyncPosition", Body::Work), // 0x5f
    entry("Command60WeaponSwap", Body::Work), // 0x60
    entry("Command61MercEquipItem", Body::Work), // 0x61
    entry("Command62ResurrectMerc", Body::Work), // 0x62
    entry("Command63ItemToBeltAuto", Body::Work), // 0x63
    entry("", Body::Null), // 0x64
    entry("", Body::Null), // 0x65
    entry("Command66WardenResponseReturnOk", Body::Ok), // 0x66
];

pub fn gate(id: u8) -> Option<Gate> {
    match id {
        0 | FIRST_SETUP_ID.. => None,
        0x14 | 0x15 | 0x3c | 0x43 | 0x66 => Some(Gate::Always),
        0x41 => Some(Gate::Dead),
        _ => Some(Gate::Interruptible),
    }
}

/// Dispatch outcome for this session state, or `None` for setup IDs.
pub fn disposition(state: SessionState, id: u8) -> Option<Disposition> {
    let entry = IN_GAME.get(usize::from(id))?;
    if c2s_frame_len(&[id]) == FrameLen::Unsupported {
        return Some(Disposition::Wedge);
    }
    Some(match state {
        SessionState::BeforeLogon => Disposition::Dropped,
        SessionState::Admitted | SessionState::Active => Disposition::Handle {
            gate: gate(id)?,
            body: entry.body,
        },
    })
}

/// Whether activity is the only effect in every gate state.
pub fn stamp_only(id: u8) -> bool {
    matches!(IN_GAME.get(usize::from(id)), Some(Entry { body: Body::BadParams | Body::Ok, .. }))
}

/// Maximum idle seconds between handler calls before the host disconnects all clients and
/// destroys the game.
pub const GAME_IDLE_LIMIT_SECONDS: u32 = 0x708;

/// Game activity in wall-clock seconds. Creation clamps the first stamp to at least 2. A
/// dispatched request refreshes it after the gate and before the handler if it exceeds 1. The
/// client's timeout is stamped separately before the gate.
///
/// After ticking and flushing, reap the game if its stamp is 1 or its unsigned age exceeds
/// [`GAME_IDLE_LIMIT_SECONDS`]. Send 0xB0 and 0x06 to each client, save during cleanup and
/// destroy the game.
///
/// The session assumes a living, interruptible player. Only 0x41 requires a dead player, so all
/// other sized in-game IDs pass the gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GameActivity {
    last: u32,
    // Wall-clock second corresponding to zero on the session's millisecond clock.
    epoch: u32,
    /// Millisecond tick of the first empty frame. Zero while clients are present.
    last_update_tick: u32,
}

/// Milliseconds an empty game survives before the tick destroys it.
pub const EMPTY_GAME_LIMIT_MILLIS: u32 = 300_000;
/// Frames between which an empty game is destroyed at once (exclusive bounds).
pub const EMPTY_GAME_FRAMES: (u32, u32) = (0x5dc, 0x1d4c);

impl GameActivity {
    /// The game is created at `wall_millis` on the session clock; `unix_seconds` is the
    /// wall-clock second at the same instant.
    pub fn created(wall_millis: u64, unix_seconds: u32) -> Self {
        let epoch = unix_seconds.wrapping_sub((wall_millis / 1000) as u32);
        let mut activity = Self {
            last: 0,
            epoch,
            last_update_tick: 0,
        };
        let now = activity.seconds(wall_millis);
        activity.last = if now <= 1 { 2 } else { now };
        activity
    }

    /// Created now on the real wall clock.
    pub fn created_now(wall_millis: u64) -> Self {
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs() as u32);
        Self::created(wall_millis, unix)
    }

    fn seconds(&self, wall_millis: u64) -> u32 {
        self.epoch.wrapping_add((wall_millis / 1000) as u32)
    }

    /// Whether the handler gate allows this ID for a living player.
    pub fn reaches_handler(id: u8) -> bool {
        matches!(gate(id), Some(Gate::Always | Gate::Interruptible))
            && c2s_frame_len(&[id]) != FrameLen::Unsupported
    }

    /// An in-game request with this id is dispatched at `wall_millis`.
    pub fn dispatch(&mut self, id: u8, wall_millis: u64) {
        if Self::reaches_handler(id) && self.last > 1 {
            self.last = self.seconds(wall_millis);
        }
    }

    /// The post-tick reaping test.
    pub fn expired(&self, wall_millis: u64) -> bool {
        self.last == 1 || self.seconds(wall_millis).wrapping_sub(self.last) > GAME_IDLE_LIMIT_SECONDS
    }

    /// Clear the empty-game stamp while clients are present. Otherwise record the first empty
    /// tick, leaving zero unset. Pass elapsed empty milliseconds to `game_frame`. Return true
    /// to destroy the game after more than five empty minutes or on frames 1501 through 7499.
    pub fn tick_clients(
        &mut self,
        clients: usize,
        tick_millis: u32,
        game_frame: impl FnOnce(u32) -> u32,
    ) -> bool {
        if clients != 0 {
            self.last_update_tick = 0;
            return false;
        }
        if self.last_update_tick == 0 {
            self.last_update_tick = tick_millis;
        }
        let empty_for = tick_millis.wrapping_sub(self.last_update_tick);
        let frame = game_frame(empty_for);
        empty_for > EMPTY_GAME_LIMIT_MILLIS
            || (frame > EMPTY_GAME_FRAMES.0 && frame < EMPTY_GAME_FRAMES.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_game_survives_five_minutes_outside_the_destroying_frame_window() {
        let mut game = GameActivity::created(0, 100);
        // Clients present: never destroyed, the stamp stays clear.
        assert!(!game.tick_clients(2, 5, |_| 3000));
        assert_eq!(game.last_update_tick, 0);
        // A young game (frame <= 1500) and an old one (frame >= 7500) wait 300000 ms.
        for frame in [0x5dc, 0x1d4c, 0] {
            let mut empty = game;
            assert!(!empty.tick_clients(0, 1000, |_| frame));
            assert_eq!(empty.last_update_tick, 1000);
            assert!(!empty.tick_clients(0, 301_000, |elapsed| {
                assert_eq!(elapsed, 300_000);
                frame
            }));
            assert!(empty.tick_clients(0, 301_001, |_| frame));
            // A returning client clears the stamp.
            assert!(!empty.tick_clients(1, 301_001, |_| frame));
            assert_eq!(empty.last_update_tick, 0);
        }
        // Frames 1501..=7499 destroy at the first empty tick.
        for frame in [0x5dd, 0x1d4b] {
            let mut empty = game;
            assert!(empty.tick_clients(0, 1000, |_| frame));
        }
        // A zero tick leaves the stamp unset, so the next tick stamps again.
        let mut empty = game;
        assert!(!empty.tick_clients(0, 0, |_| 0));
        assert_eq!(empty.last_update_tick, 0);
        assert!(!empty.tick_clients(0, 7, |elapsed| {
            assert_eq!(elapsed, 0);
            0
        }));
        assert_eq!(empty.last_update_tick, 7);
    }

    #[test]
    fn game_activity_follows_creation_dispatch_and_the_reaping_test() {
        // Creation raises second 0 or 1 to 2; the limit is a strict unsigned difference.
        for unix in [0, 1] {
            let game = GameActivity::created(0, unix);
            assert_eq!(game.last, 2);
            assert!(!game.expired(u64::from(GAME_IDLE_LIMIT_SECONDS + 2 - unix) * 1000));
            assert!(game.expired(u64::from(GAME_IDLE_LIMIT_SECONDS + 3 - unix) * 1000));
        }
        let mut game = GameActivity::created(5_000, 1_000_000);
        assert!(!game.expired(5_000 + 1_800_999));
        assert!(game.expired(5_000 + 1_801_000));
        // A dispatched handler restarts the window; ids that cannot reach one do not.
        game.dispatch(0x01, 1_000_000);
        for id in [0x41, 0x00, 0x2b, 0x2c, FIRST_SETUP_ID, 0x6d] {
            game.dispatch(id, 1_700_000);
        }
        assert!(!game.expired(1_000_000 + 1_800_999));
        assert!(game.expired(1_000_000 + 1_801_000));
        // Status-only handlers also refresh game activity.
        for id in [0x14, 0x2d, 0x66] {
            assert!(GameActivity::reaches_handler(id));
        }
        // Elapsed wall seconds use wrapping unsigned subtraction.
        let mut wrapped = GameActivity::created(0, u32::MAX - 10);
        assert!(!wrapped.expired(1_790_000));
        wrapped.dispatch(0x15, 20_000);
        assert!(!wrapped.expired(20_000 + 1_800_999));
        assert!(wrapped.expired(20_000 + 1_801_000));
    }

    #[test]
    fn every_null_slot_is_unsized_and_every_handled_id_is_sized() {
        for id in 0..FIRST_SETUP_ID {
            let unsized_id = c2s_frame_len(&[id]) == FrameLen::Unsupported;
            let null = IN_GAME[usize::from(id)].body == Body::Null;
            // 0x2C has a function but no width, so it can never reach it.
            assert!(!null || unsized_id, "{id:#04x} null slot with a width");
            assert_eq!(unsized_id, null || id == 0x2c, "{id:#04x}");
        }
        let wedged: Vec<u8> = (0..FIRST_SETUP_ID)
            .filter(|&id| disposition(SessionState::Active, id) == Some(Disposition::Wedge))
            .collect();
        assert_eq!(
            wedged,
            [0x00, 0x2b, 0x2c, 0x4a, 0x4e, 0x55, 0x56, 0x57, 0x5a, 0x5b, 0x5c, 0x64, 0x65]
        );
        assert_eq!(disposition(SessionState::Active, FIRST_SETUP_ID), None);
    }

    #[test]
    fn states_follow_the_pinned_entry_and_gate() {
        assert_eq!(disposition(SessionState::BeforeLogon, 0x01), Some(Disposition::Dropped));
        assert_eq!(disposition(SessionState::BeforeLogon, 0x2b), Some(Disposition::Wedge));
        for state in [SessionState::Admitted, SessionState::Active] {
            assert_eq!(
                disposition(state, 0x41),
                Some(Disposition::Handle { gate: Gate::Dead, body: Body::Work })
            );
            assert_eq!(
                disposition(state, 0x66),
                Some(Disposition::Handle { gate: Gate::Always, body: Body::Ok })
            );
            assert_eq!(
                disposition(state, 0x2d),
                Some(Disposition::Handle { gate: Gate::Interruptible, body: Body::BadParams })
            );
        }
        let stamp: Vec<u8> = (0..FIRST_SETUP_ID).filter(|&id| stamp_only(id)).collect();
        assert_eq!(stamp, [0x0b, 0x22, 0x2c, 0x2d, 0x2e, 0x39, 0x42, 0x43, 0x45, 0x52, 0x66]);
        assert_eq!(IN_GAME[0x3f].handler, "Command3FPlayEmote");
    }
}
