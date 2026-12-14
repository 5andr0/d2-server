//! Departure releases every pet list after saving, without retaining a hireling for revival.

use crate::{
    egress::frame::Game,
    monster::{ai::{UNIT_PLAYER, UnitId}, live::{Area, Ctx, combat::{flush_direct, merc_load::PETTYPE_HIREABLE}}},
};

impl Area {
    pub(crate) fn free_departing_pets(&mut self, game: &mut Game, client: usize) {
        let Some(owner) = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client)).map(|u| u.id) else {
            return;
        };
        let Some(lists) = self.st.combat.summon.pets.remove(&owner) else { return };
        self.with_ctx(|ctx| {
            for (index, list) in lists.into_iter().enumerate().skip(1) {
                for guid in list.pets {
                    if index == PETTYPE_HIREABLE {
                        ctx.free_departing_hireling(guid);
                    } else {
                        ctx.kill_handler_pet(guid);
                    }
                }
            }
        });
        self.st.combat.summon.necro_pet.remove(&owner);
        self.st.combat.summon.skill_order.remove(&owner);
        self.st.combat.merc.pet_data.retain(|&(unit, _), _| unit != owner);
        if let Some(loot) = self.st.loot.as_mut() {
            loot.inventory(client).hireling = None;
            loot.remove_hireling_inventories(|h| h.owner_client == client);
        }
        // Deliver the summon log before disconnect callbacks and any immediate rejoin.
        flush_direct(&mut self.st, game);
    }
}

impl Ctx<'_> {
    fn free_departing_hireling(&mut self, guid: u32) {
        let Some(pet) = self.find_monster(guid) else { return };
        // Dismissal by GUID would notify twice on departure.
        self.broadcast_pet(0, 0, 0, 0, guid);
        self.free_unlisted_hireling(pet);
    }

    /// Departure and replacement send their own pet updates. Only the room update removes
    /// the visible monster, and an unplaced hireling has no room to notify.
    pub(in crate::monster::live::combat) fn free_unlisted_hireling(&mut self, pet: UnitId) {
        self.st.combat.merc.mercs.remove(&pet);
        self.st.combat.summon.merc_dying.remove(&pet);
        self.free_monster_with_room_delete(pet);
    }
}
