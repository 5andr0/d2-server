//! NPC transaction, item service, skill and hireling replies.

use d2_gs::d2gs_messages::{ServerMessage, s2c};

/// Transaction reply 0x2A contains trade type, result, four padding bytes, unit ID and gold.
/// Padding at 3..7 is assumed to be zero.
pub(crate) fn transaction(result: u8, gold: i32, unit: i32, trade_type: u8) -> Vec<u8> {
    let mut p = Vec::with_capacity(15);
    p.push(0x2A);
    p.push(trade_type);
    p.push(result);
    p.extend_from_slice(&[0; 4]);
    p.extend_from_slice(&unit.to_le_bytes());
    p.extend_from_slice(&gold.to_le_bytes());
    p
}

/// Hireling offer (0x4E) with a 16-bit name and 32-bit seed.
pub(crate) fn merc_for_hire(name: u16, seed: u32) -> Vec<u8> {
    ServerMessage::MercForHire(s2c::MercForHire { name_id: name, seed }).encode()
}

/// Start of the hireling offer list (0x4F).
pub(crate) fn merc_list_start() -> Vec<u8> {
    ServerMessage::MercListStart(s2c::MercListStart {}).encode()
}

/// Revival quote (0x9B) with a 16-bit name and 32-bit cost.
pub(crate) fn merc_revive_cost(name: u16, cost: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(7);
    p.push(0x9B);
    p.extend_from_slice(&name.to_le_bytes());
    p.extend_from_slice(&cost.to_le_bytes());
    p
}

/// Item service outcomes for reworked and refused items.
pub(crate) const ITEM_ACCEPT_DONE: u8 = 6;
pub(crate) const ITEM_ACCEPT_REFUSED: u8 = 7;

/// Imbue, socket and personalization reply 0x58 contains the NPC ID and UI type. The final state
/// byte is assumed to be zero.
pub(crate) fn item_accept(npc_guid: u32, ui_type: u8) -> Vec<u8> {
    let mut packet = vec![0x58];
    packet.extend_from_slice(&npc_guid.to_le_bytes());
    packet.push(ui_type);
    packet.push(0);
    packet
}

/// Skill level update 0x21 carries unit type, removal flag, unit ID, skill ID, base level, bonus
/// and a zero padding byte.
pub(crate) fn set_skill_level(unit_type: u8, unit_id: u32, skill: u16, base_amount: u8, bonus_level: u8, remove: u8) -> Vec<u8> {
    let mut p = Vec::with_capacity(12);
    p.push(0x21);
    p.push(unit_type);
    p.push(remove);
    p.extend_from_slice(&unit_id.to_le_bytes());
    p.extend_from_slice(&skill.to_le_bytes());
    p.push(base_amount);
    p.push(bonus_level);
    p.push(0);
    p
}

/// Result codes for NPC transaction replies (0x2A).
pub(crate) mod result {
    pub(crate) const BOUGHT: u8 = 0;
    pub(crate) const SOLD: u8 = 1;
    pub(crate) const REPAIRED: u8 = 2;
    pub(crate) const IDENTIFIED: u8 = 3;
    pub(crate) const HIRED: u8 = 5;
    pub(crate) const ITEM_GONE: u8 = 7;
    pub(crate) const BAD_NPC: u8 = 9;
    pub(crate) const NO_ROOM: u8 = 10;
    pub(crate) const NOT_ALLOWED: u8 = 0xB;
    pub(crate) const NO_GOLD: u8 = 0xC;
    pub(crate) const SPAWN_FAILED: u8 = 0xF;
}
