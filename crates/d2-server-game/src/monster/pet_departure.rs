//! Departure releases every pet list after saving, without retaining a hireling for revival.

use std::collections::BTreeSet;

use crate::{
    egress::frame::Game,
    monster::{ai::{UNIT_PLAYER, UnitId}, live::{Area, Ctx, combat::{flush_direct, merc_load::PETTYPE_HIREABLE}}},
};

impl Area {
    pub(crate) fn free_departing_pets(&mut self, game: &mut Game, client: usize) {
        self.forget_hirelings(client);
        let Some(owner) = self.player_of(client) else { return };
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
        self.forget_pet_owner(owner);
        // Deliver the summon log before disconnect callbacks and any immediate rejoin.
        flush_direct(&mut self.st, game);
    }

    /// Free the pets of a joiner nobody has seen, with the `hireling` that may not be listed yet.
    pub(crate) fn discard_joining_pets(&mut self, client: usize, hireling: Option<u32>) {
        self.forget_hirelings(client);
        let Some(owner) = self.player_of(client) else { return };
        let lists = self.st.combat.summon.pets.remove(&owner).unwrap_or_default();
        let pets: BTreeSet<u32> = lists.into_iter().flat_map(|list| list.pets).chain(hireling).collect();
        self.with_ctx(|ctx| {
            for guid in pets {
                if let Some(pet) = ctx.find_monster(guid) {
                    ctx.free_unlisted_hireling(pet);
                }
            }
        });
        self.forget_pet_owner(owner);
    }

    fn player_of(&self, client: usize) -> Option<UnitId> {
        self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client)).map(|u| u.id)
    }

    fn forget_pet_owner(&mut self, owner: UnitId) {
        self.st.combat.summon.necro_pet.remove(&owner);
        self.st.combat.summon.skill_order.remove(&owner);
        self.st.combat.merc.pet_data.retain(|&(unit, _), _| unit != owner);
    }

    /// The equipment is restored before the hireling, so it can exist without one.
    fn forget_hirelings(&mut self, client: usize) {
        if let Some(loot) = self.st.loot.as_mut() {
            loot.inventory(client).hireling = None;
            loot.remove_hireling_inventories(|h| h.owner_client == client);
        }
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
