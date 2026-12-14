//! Player kill attribution, death announcements and ear drops.

use std::sync::Arc;

use super::summon::{ITEMFLAG_BOUGHT, LootItemUnits};
use super::*;
use crate::item::drop::quality;
use crate::item::generate::{GenContext, Named, create_item_instance, flag as item_flag};

/// Item class for the ear code.
const EAR_CODE: u32 = u32::from_le_bytes(*b"ear ");

impl Ctx<'_> {
    /// Drop an ear for a kill by another player or a monster owned by another player.
    pub(super) fn is_pvp_death(&self, victim: UnitId, killer: UnitId) -> bool {
        if self.u(victim).kind != UNIT_PLAYER || victim == killer {
            return false;
        }
        match self.u(killer).kind {
            UNIT_PLAYER => true,
            UNIT_MONSTER => self.ai_owner(killer).is_some_and(|owner| self.u(owner).kind == UNIT_PLAYER && owner != victim),
            _ => false,
        }
    }

    /// Credit a monster kill to its player owner in the death announcement.
    pub(super) fn slain_by(&self, killer: UnitId) -> UnitId {
        if self.u(killer).kind == UNIT_MONSTER
            && let Some(owner) = self.ai_owner(killer)
            && self.u(owner).kind == UNIT_PLAYER
        {
            return owner;
        }
        killer
    }

    /// Create a normal ear with the victim's name, low eight bits of level and hardcore flag. Drop
    /// it near the victim.
    pub(super) fn drop_ear_on_pvp_death(&mut self, victim: UnitId) {
        let Some(data) = self.st.loot.as_ref().map(|loot| Arc::clone(&loot.data)) else {
            self.unported(victim, "ItemDropEarOnPvpDeath without the item tables");
            return;
        };
        let tables = &data.tables;
        let Some(class_id) = tables.class_from_code(EAR_CODE) else { return };
        let (pos, Some(room)) = (self.u(victim).pos, self.u(victim).room) else { return };
        let level = self.u(victim).stat(stat::LEVEL);
        let expansion = self.st.rules.expansion;
        let ctx = GenContext {
            class_id,
            quality: quality::NORMAL,
            file_index: 0,
            flags: item_flag::IGNORE | ITEMFLAG_BOUGHT,
            item_level: level.max(1),
            pos: (0, 0),
            item_format: if expansion { 0x65 } else { 2 },
            expansion,
            difficulty: self.st.rules.difficulty,
            closed_non_ladder: false,
            source_class: Some(self.u(victim).class_id),
            source_is_player: true,
        };
        let mut name = self.st.combat.names.get(&victim).cloned().unwrap_or_default();
        if let Some(end) = name.iter().position(|&b| b == 0) {
            name.truncate(end);
        }
        let hardcore = self.st.combat.hardcore.contains(&victim);
        let frame = self.now();
        let Some(loot) = self.st.loot.as_mut() else { return };
        // Skip ear creation if no drop cell is available.
        let Some(spot) = loot.find_best_spot(&self.st.map, Some(room), pos) else { return };
        let Some(mut item) = create_item_instance(tables, &mut LootItemUnits(loot), &ctx) else { return };
        item.named = Named { name, ear_level: level as u8, realm: (0, 0) };
        if hardcore {
            item.flags |= item_flag::HARDCORE;
        }
        loot.refresh_item_replenish(&item, frame);
        loot.drop_item_at(&mut self.st.map, None, item, spot, frame);
    }
}

#[cfg(test)]
#[path = "pvp_tests.rs"]
mod tests;
