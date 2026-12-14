//! Queued packet writers use `d2_gs::d2gs_send` for field widths and length checks and
//! `BitBuffer` for packed fields.

use d2_gs::d2gs_send as send;
pub use d2_gs::d2gs_send::{
    byte_int, corpse_assign, experience, gold, health_update, npc_wants_interact, player_flags, player_join,
    player_party, player_relationship, remove_client, roster_update, score_update, state_command, vitals_big,
    vitals_medium, vitals_small, ChatStart, EventMessage, PlayerJoin, STAT_GOLD,
};
pub use d2_bits::fog::BitBuffer;

use super::Halt;

impl From<send::Halt> for Halt {
    fn from(halt: send::Halt) -> Self {
        Halt(halt.0)
    }
}

/// Attribute packets 0x1D through 0x1F use a 16-bit stat ID but halt at IDs of 0xFF or higher.
pub fn set_attribute(stat: u16, value: u32) -> Result<Vec<u8>, Halt> {
    Ok(send::set_attribute(stat, value)?)
}

/// Player stat change (0x20), 10 bytes. Halt at stat IDs of 0xFF or higher.
pub fn stat_change_player(opcode: u8, guid: u32, stat: u16, value: u32) -> Result<Vec<u8>, Halt> {
    Ok(send::stat_change_player(opcode, guid, stat, value)?)
}

/// System message (0x5A), 40 bytes. Halt if the first name reaches 16 bytes.
pub fn system_message(event: &EventMessage) -> Result<Vec<u8>, Halt> {
    Ok(send::system_message(event)?)
}

/// Chat start (0x26) halts on messages of 0x100 bytes or more.
pub fn chat_start(chat: &ChatStart<'_>) -> Result<Vec<u8>, Halt> {
    Ok(send::chat_start(chat)?)
}
