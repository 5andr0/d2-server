//! Quest interaction prompts (0x8A). The caller selects candidate NPCs and supplies each
//! quest's active filter.

use super::{Halt, frame::Game, writers};

/// Monster unit type sent in the prompt.
pub const UNIT_MONSTER: u8 = 1;

/// NPC identity and eligibility for interaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Npc {
    pub guid: u32,
    pub class_id: i32,
    /// The `interact` flag in `MonStats.txt` (bit 1 of the second flag byte). An unknown class
    /// has no flag.
    pub interact: Option<bool>,
}

/// A quest in traversal order.
pub struct QuestEntry<'a> {
    pub act: u8,
    /// Test this NPC against the player's quest state.
    pub active: &'a dyn Fn(&Npc) -> bool,
}

/// For an interactive NPC, the first accepting quest in the client's act queues `8a 01 guid`
/// and returns true. Halt if the game has no selected quest set.
pub fn quest_npc_wants_interact(
    game: &mut Game,
    client: usize,
    client_act: u8,
    npc: &Npc,
    picked_set: bool,
    quests: &[QuestEntry<'_>],
) -> Result<bool, Halt> {
    if npc.interact != Some(true) {
        return Ok(false);
    }
    if !picked_set {
        return Err(Halt("QuestNpcWantsInteract without a picked quest set"));
    }
    for quest in quests {
        if quest.act == client_act && (quest.active)(npc) {
            let packet = writers::npc_wants_interact(UNIT_MONSTER, npc.guid);
            game.clients[client].queue_packet(&packet);
            return Ok(true);
        }
    }
    Ok(false)
}
