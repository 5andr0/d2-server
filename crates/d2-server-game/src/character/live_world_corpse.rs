//! Restore a corpse after loading the player's inventory. The body uses the owner's class and its
//! own seed. Players already in the game see ownership on load and again at town placement.
//! The owner joins the player list between those announcements.
//!
//! Save the corpse with the most valuable items, or an empty list if no corpse holds items.

use std::io;

use super::{LivePlayer, LiveWorld};
use crate::{egress::frame::Client, egress::writers, monster::ai::UnitId};

impl LiveWorld {
    /// Return the body GUID and whether the corpse block can be saved from live state. This
    /// requires a decoded block and complete item restoration. Load a body only when the owner's
    /// inventory is live.
    pub(super) fn load_corpse(&mut self, index: usize, owner_guid: u32, player: &LivePlayer, items_live: bool, client: &mut Client) -> (Option<u32>, bool) {
        let (records, saved_list) = match &player.corpse {
            None => return (None, false),
            Some(None) => return (None, items_live),
            Some(Some(_)) if !items_live => {
                eprintln!("live world: dead body list kept as saved: the player's item list is not live");
                return (None, false);
            }
            Some(Some((records, saved_list))) => (records, saved_list),
        };
        // Allocate a player GUID and draw the body's seed from the game stream.
        let corpse_guid = self.area.loaded_body_guid(owner_guid);
        let _ = self.rng.link_player(corpse_guid);
        let loot = self.area.st.loot.as_mut().expect("the live area has items");
        let Some(direct) = loot.load_corpse_items(index, i32::from(client.class), corpse_guid, records, saved_list, self.area.st.ladder) else {
            eprintln!("live world: dead body list kept as saved: {} records, {:?}", records.len(), loot.unported);
            return (None, false);
        };
        self.announce_loaded_body(owner_guid, corpse_guid, client, direct);
        (Some(corpse_guid), true)
    }

    pub(super) fn announce_loaded_body(&mut self, owner_guid: u32, corpse_guid: u32, client: &mut Client, direct: Vec<Vec<u8>>) {
        // The body's client is the owner's: the 0x22 item skills of its records go there.
        for packet in direct {
            client.queue_packet(&packet);
        }
        client.corpses.push(corpse_guid);
        self.assign_corpse(owner_guid, corpse_guid);
    }

    /// Place the loaded body in the joining act's town and repeat the assignment to every client.
    pub(super) fn place_loaded_corpse(&mut self, unit: UnitId, join_act: u8, owner_guid: u32, corpse_guid: u32) -> io::Result<()> {
        let (room, at) = self.body_spawn(join_act)?;
        self.area.place_loaded_body(unit, corpse_guid, (at[0], at[1]), room.map(|room| room as u32));
        self.assign_corpse(owner_guid, corpse_guid);
        Ok(())
    }

    /// Broadcast only to players whose units have been placed. Skip corpse units.
    fn assign_corpse(&mut self, owner_guid: u32, corpse_guid: u32) {
        let packet = writers::corpse_assign(true, owner_guid, corpse_guid);
        let clients: Vec<usize> = self.area.st.units.iter().filter_map(|unit| unit.client).collect();
        for to in clients {
            if let Some(client) = self.game.clients.get_mut(to) {
                client.queue_packet(&packet);
            }
        }
    }

    /// Return the position and items of the most valuable body, preferring the later body on ties.
    /// Return `Ok(None)` for no items and `Err(())` if pricing fails.
    pub(super) fn saved_corpse(&mut self, index: usize) -> Result<Option<(u32, u32, Vec<u8>)>, ()> {
        let Some((guid, (x, y))) = self.chosen_corpse(index)? else { return Ok(None) };
        let list = self.area.st.loot.as_mut().and_then(|loot| loot.corpse_item_list(guid)).ok_or(())?;
        Ok(Some((x as u32, y as u32, list)))
    }

    pub(super) fn chosen_corpse(&mut self, index: usize) -> Result<Option<(u32, (i32, i32))>, ()> {
        let Some(loot) = self.area.st.loot.as_ref() else { return Ok(None) };
        // The owner's corpse list in the order the bodies joined it.
        let bodies: Vec<(u32, (i32, i32))> = loot
            .corpses
            .iter()
            .filter(|body| body.owner_client == index && !body.inventory.items.is_empty())
            .filter_map(|body| {
                let unit = self.area.st.combat.corpses.iter().find(|unit| unit.guid == body.guid)?;
                Some((body.guid, unit.placement().map_or((0, 0), |(_, pos)| pos)))
            })
            .collect();
        let chosen = match bodies.as_slice() {
            [] => return Ok(None),
            &[one] => one,
            _ => {
                let mut best = None;
                let mut best_value = 0u32;
                for &(guid, pos) in &bodies {
                    let items = self.area.st.loot.as_ref().and_then(|loot| loot.corpses.iter().find(|body| body.guid == guid)).map(|body| body.inventory.items.clone()).unwrap_or_default();
                    let Some(value) = self.corpse_items_value(index, &items) else {
                        if let Some(loot) = self.area.st.loot.as_mut() {
                            loot.unported.push((guid, "SaveCorpseItems with several dead bodies without the price tables"));
                        }
                        return Err(());
                    };
                    if value >= best_value {
                        best_value = value;
                        best = Some((guid, pos));
                    }
                }
                best.expect("a body holds items")
            }
        };
        Ok(Some(chosen))
    }
}
