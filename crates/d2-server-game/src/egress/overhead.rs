//! Player overhead text arrives in 0x14, appears via 0x26 and clears via 0x76. Event 6 expires
//! it at `frame + min(len, 0xFE) * 8 + 0x7D`.

use super::{
    frame::{self, Game, PlayerTimer, UNIT_PLAYER, relation},
    writers,
};

/// Text retained until expiration or replacement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hover {
    /// Message bytes without the terminator.
    pub message: Vec<u8>,
    /// Language code supplied by the incoming packet.
    pub language: u8,
    /// Frame when the text should disappear.
    pub expire_frame: u32,
}

/// Possible outcomes of an overhead command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverheadStatus {
    Ok,
    BadParams,
    BadData,
}

/// Return `None` for an empty message. Store up to 0xFF bytes but cap the duration at 0xFE
/// characters.
pub fn alloc(message: &[u8], frame: u32, language: u8) -> Option<Hover> {
    if message.is_empty() {
        return None;
    }
    let clamped = message.len().min(0xFE) as u32;
    Some(Hover {
        message: message.to_vec(),
        language,
        expire_frame: frame.wrapping_add(clamped * 8 + 0x7D),
    })
}

/// Handle the complete player command `[0x14][unk][lang][message\0][sender\0]...`.
pub fn overhead_message(game: &mut Game, client: usize, packet: &[u8]) -> OverheadStatus {
    let size = packet.len();
    if !(4..=0x113).contains(&size) {
        return OverheadStatus::BadParams;
    }
    let text = &packet[3..];
    let length = text.iter().position(|&byte| byte == 0).unwrap_or(text.len());
    if length == 0 {
        return OverheadStatus::Ok;
    }
    if length >= 0x100 {
        return OverheadStatus::BadData;
    }
    let message = &text[..length];
    // A 0xFF byte drops the message.
    if message.contains(&0xFF) {
        return OverheadStatus::Ok;
    }
    game.clients[client].hover = None;
    let Some(hover) = alloc(message, game.frame, packet[2]) else {
        return OverheadStatus::Ok;
    };
    let expire = hover.expire_frame;
    game.clients[client].hover = Some(hover);
    frame::link_unit(game, client);
    game.clients[client].has_text_message = true;
    let due = (game.frame + 1).max(expire);
    frame::set_event(game, client, PlayerTimer::Hover, due);
    OverheadStatus::Ok
}

/// Event 6 removes expired text and links the unit for a text update. If the text is still
/// current, reschedule the event for its expiry frame.
pub fn hover_text_event(game: &mut Game, client: usize) {
    let Some(hover) = game.clients[client].hover.as_ref() else {
        return;
    };
    let expire = hover.expire_frame;
    if expire <= game.frame {
        game.clients[client].hover = None;
        frame::link_unit(game, client);
        game.clients[client].has_text_message = true;
        return;
    }
    frame::set_event(game, client, PlayerTimer::Hover, expire);
}

/// Clear missing text with 0x76. A recipient without a controlled unit always sees current
/// text. Otherwise flag 4 in the viewer's entry for the owner or flag 2 in the owner's entry
/// for the viewer blocks delivery. Self-delivery has no relationship flags.
pub fn hover_text_for(game: &Game, unit: usize, recipient: usize) -> Option<Vec<u8>> {
    let owner = &game.clients[unit];
    let Some(hover) = owner.hover.as_ref() else {
        return Some(writers::byte_int(0x76, UNIT_PLAYER, owner.guid));
    };
    let viewer = &game.clients[recipient];
    if viewer.unit.is_some() && unit != recipient {
        let viewer_flags = viewer
            .list_entry(owner.guid)
            .map_or(0, |entry| entry.relationship_flags);
        let owner_flags = owner
            .list_entry(viewer.guid)
            .map_or(0, |entry| entry.relationship_flags);
        if viewer_flags & relation::HOVER_BLOCK_VIEWER != 0
            || owner_flags & relation::HOVER_BLOCK_OWNER != 0
        {
            return None;
        }
    }
    writers::chat_start(&writers::ChatStart {
        message_type: 5,
        language: hover.language,
        sub_type: UNIT_PLAYER,
        guid: owner.guid,
        message_color: 0,
        color: 0,
        name: b"",
        message: &hover.message,
    })
    .ok()
}
