//! Move the cursor item and equipped items on death. Clone them into the corpse inventory,
//! preserving equipment slots and storing the cursor item in the grid. Placement omits the
//! inventory. Later equipment changes are visible to nearby players.
//!
//! Drop items that do not fit or exceed the 15-body limit. Belt overflow, set bonuses, despawn
//! timers and quest events follow the resulting item locations. See `crate::item::corpse_pickup`
//! for recovery.

use super::body::UPDATE_TAKEN;
use super::cube::FLAG_MAGICAL;
use super::generate::{Item, PAGE_NONE, despawn_frame, flag, mode};
use super::ground::{BodyPickup, GroundItem, Loot};
use super::pickup::{Inventory, PAGE_INVENTORY, UNIT_PLAYER, UPDATE_EQUIPPED, UPDATE_PUT_IN_CONTAINER, find_grid_position, grid_cells};
use super::stack::DEFAULT_ITEM_SKILLS;
use super::tables::{ItemTables, item_type};
use crate::path::CollisionMap;
use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_items::item_codec::Item as SavedItem;

/// Last body slot visited on death.
const LAST_BODY_LOC: u8 = 12;

/// A restored body has no base strength or dexterity and cannot receive item bonuses.
/// Its equipment check therefore fails for every intact item in an active slot.
fn disabled_on_body(item: &Item) -> bool {
    item.mode == mode::EQUIPMENT && (1..=10).contains(&item.body_loc) && item.flags & flag::BROKEN == 0
}

/// Corpse inventory owned by the dead player's ID.
#[derive(Clone, Debug)]
pub(crate) struct CorpseInventory {
    /// The body's player-unit GUID.
    pub(crate) guid: u32,
    /// Dead player's client.
    pub(crate) owner_client: usize,
    pub(crate) room: Option<u32>,
    /// The cloned items and the body's update list.
    pub(crate) inventory: Inventory,
}

impl CorpseInventory {
    /// Even the owner controls a different player unit. A stored item can trigger a
    /// refresh without exposing the item itself to any viewer.
    pub(crate) fn update_packets(&self, tables: &ItemTables) -> Vec<Vec<u8>> {
        if !self.inventory.refresh {
            return Vec::new();
        }
        let unit_id = self.guid;
        let mut packets = super::body::observer_item_packets(tables, &self.inventory, (UNIT_PLAYER, unit_id));
        packets.push(ServerMessage::Relator1(s2c::Relator1 { unit_type: UNIT_PLAYER, unit_id, ..Default::default() }).encode());
        packets.push(ServerMessage::Relator2(s2c::Relator2 { unit_type: UNIT_PLAYER, unit_id, ..Default::default() }).encode());
        packets
    }
}

/// What [`Loot::create_corpse_items`] and [`Loot::drop_all_items`] did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct DeathItems {
    /// `(original guid, clone guid, body location; 0 for the hand item)` of each clone in the
    /// body.
    pub(crate) in_body: Vec<(u32, u32, u8)>,
    /// `(original guid, clone guid, x, y)` of each clone dropped to the ground.
    pub(crate) dropped: Vec<(u32, u32, i32, i32)>,
}

impl Loot {
    /// Allocate fresh IDs and unit and modifier seeds, preserving the creation seed. Set the server
    /// flag, clear the new flag and clone socket fillers in order after the parent.
    pub(crate) fn clone_item(&mut self, item: &Item) -> Item {
        let mut clone = item.clone();
        let (guid, seed, item_seed) = self.create_item_unit();
        clone.guid = guid;
        // A new unit inherits the saved item fields. Withdrawal history belongs to the old unit.
        clone.previous_page = PAGE_INVENTORY;
        clone.seed = seed;
        clone.mod_seed = item_seed.low();
        clone.item_seed = item_seed;
        clone.flags = (item.flags | flag::SERVER) & !flag::NEW;
        clone.socketed = item.socketed.iter().map(|child| self.clone_item(child)).collect();
        clone
    }

    /// Clear the hand and send 0x42 without a separate item message.
    fn take_cursor_for_deletion(&mut self, client: usize, player_guid: u32) -> Option<Item> {
        let inventory = self.inventory(client);
        let index = inventory.hand_item()?;
        let item = inventory.items.remove(index);
        let mut packet = vec![0x42, UNIT_PLAYER];
        packet.extend_from_slice(&player_guid.to_le_bytes());
        inventory.direct.push(packet);
        inventory.refresh = true;
        Some(item)
    }

    pub(crate) fn clear_cursor_and_delete_item(&mut self, client: usize, player_guid: u32) -> Option<Item> {
        let mut item = self.take_cursor_for_deletion(client, player_guid)?;
        item.flags |= flag::REMOVED;
        self.inventory(client).removed.push(item.clone());
        self.cancel_item_replenish(&item);
        Some(item)
    }

    /// Return the unequipped item and queue removal with 0x9D action 8.
    fn unequip_for_drop(&mut self, client: usize, loc: u8) -> Option<Item> {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        let index = inventory.at_body_loc(loc)?;
        let before = inventory.items[index].clone();
        inventory.swap_primary_weapon_on_removal(tables, &before);
        let mut item = inventory.items.remove(index);
        if item.item_type == item_type::BELT {
            self.remove_item_from_belt(client, None);
        }
        // Carried items determine the remaining stats and set bonuses.
        item.flags |= flag::REMOVED;
        self.inventory(client).upsert(item.guid, UPDATE_TAKEN);
        Some(item)
    }

    /// Only unequipping sets REMOVED. Mark the original after copying, so its pending
    /// removal carries the clone marker. Socket fillers have their own flags.
    fn clone_death_item(&mut self, client: usize, player_guid: u32, loc: Option<u8>, frame: u32, for_corpse: bool) -> Option<(u32, Item)> {
        let mut original = match loc {
            None => self.take_cursor_for_deletion(client, player_guid)?,
            Some(loc) => self.unequip_for_drop(client, loc)?,
        };
        // The owner's pending removal sees the inventory page only when creating
        // a corpse. Overflow drops clone directly from the original page.
        if for_corpse {
            original.page = PAGE_INVENTORY;
        }
        let mut clone = self.clone_item(&original);
        original.flags |= FLAG_MAGICAL;
        let guid = original.guid;
        self.cancel_item_replenish(&original);
        self.inventory(client).removed.push(original);
        clone.flags &= !super::pickup::END_OF_UPDATE_CLEARED_FLAGS;
        // Both corpse and ground clones start a new deadline at the death frame.
        self.refresh_item_and_fillers_replenish(&clone, frame);
        Some((guid, clone))
    }

    /// Drop nearby, send 0x9C action 2, schedule despawn and queue event 5 for quest items. Return
    /// `None` without placing the item if no cell is free.
    pub(crate) fn drop_item(&mut self, map: &mut CollisionMap, item: Item, at: (i32, i32), room: Option<u32>, frame: u32) -> Option<(i32, i32)> {
        self.drop_item_by(map, None, item, at, room, frame)
    }

    /// Attribute the drop event to `client`.
    pub(crate) fn drop_item_by(
        &mut self,
        map: &mut CollisionMap,
        client: Option<usize>,
        item: Item,
        at: (i32, i32),
        room: Option<u32>,
        frame: u32,
    ) -> Option<(i32, i32)> {
        let spot = self.find_best_spot(map, room, at)?;
        Some(self.drop_item_at(map, client, item, spot, frame))
    }

    /// Block the selected cell and link the dropped item to its room.
    pub(crate) fn drop_item_at(&mut self, map: &mut CollisionMap, client: Option<usize>, mut item: Item, spot: (u32, (i32, i32)), frame: u32) -> (i32, i32) {
        let (room, pos) = (Some(spot.0), spot.1);
        // A classic cursor drop changes the page and position, but the next
        // cursor pickup can still report the arm of an indirect exchange.
        let from_cursor = item.mode == mode::CURSOR && client.is_some_and(|owner| {
            self.inventories.iter().any(|inv| inv.client == owner && !inv.native)
        });
        if !from_cursor {
            item.body_loc = 0;
        }
        item.mode = mode::GROUND;
        item.page = PAGE_NONE;
        item.pos = pos;
        item.action_stamp = despawn_frame(&self.data.tables, &item, frame);
        if let Some(row) = self.data.tables.item(item.class_id)
            && row.quest()
        {
            self.quest_item_events.push(super::ground::QuestItemEvent {
                client,
                body: None,
                picked_up: false,
                guid: item.guid,
                class_id: item.class_id,
                code: item.code,
                quest_id: row.quest_id(),
                mode: mode::GROUND,
                room,
                pos,
            });
        }
        self.put_on_ground(map, GroundItem { refresh: true, ..GroundItem::new(item, room) });
        pos
    }

    /// Drop belt overflow near the player and return each item's `(guid, x, y)`.
    pub(crate) fn drop_ground_drops(&mut self, map: &mut CollisionMap, client: usize, at: (i32, i32), room: Option<u32>, frame: u32) -> Vec<(u32, i32, i32)> {
        let drops = std::mem::take(&mut self.inventory(client).ground_drops);
        drops
            .into_iter()
            .filter_map(|item| {
                let guid = item.guid;
                let pos = self.drop_item_by(map, Some(client), item, at, room, frame)?;
                Some((guid, pos.0, pos.1))
            })
            .collect()
    }

    /// Transfer the player's cursor and equipped items to the new corpse.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_corpse_items(&mut self, map: &mut CollisionMap, client: usize, player_guid: u32, class_id: i32, corpse_guid: u32, at: (i32, i32), room: Option<u32>, frame: u32) -> DeathItems {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let mut out = DeathItems::default();
        // Draw the corpse seed before allocating any item clones.
        self.rng.link_player(corpse_guid);
        let owner = self.inventory(client);
        let mut body = Inventory {
            client, class_id: Some(class_id), expansion: owner.expansion, rotw: owner.rotw, ..Inventory::default()
        };
        let grid = body.page_grid(tables, class_id, PAGE_INVENTORY).map(|(w, h)| (usize::from(w), usize::from(h)));
        for loc in std::iter::once(None).chain((0..=LAST_BODY_LOC).map(Some)) {
            let Some((original, mut clone)) = self.clone_death_item(client, player_guid, loc, frame, true) else { continue };
            let placed = match loc {
                None => grid.and_then(|(w, h)| {
                    let row = tables.item(clone.class_id)?;
                    let cells = grid_cells(tables, &body, w, h);
                    find_grid_position(&cells, w, h, usize::from(row.inv_width()), usize::from(row.inv_height()))
                }).map(|(x, y)| {
                    clone.pos = (x as i32, y as i32);
                    clone.mode = mode::CONTAINER;
                    clone.page = PAGE_INVENTORY;
                    clone.body_loc = 0;
                    UPDATE_PUT_IN_CONTAINER
                }),
                Some(loc) => (body.at_body_loc(loc).is_none()).then(|| {
                    clone.place_on_body(loc);
                    UPDATE_EQUIPPED
                }),
            };
            match placed {
                Some(update) => {
                    out.in_body.push((original, clone.guid, loc.unwrap_or(0)));
                    let guid = clone.guid;
                    let pickup = BodyPickup { guid: corpse_guid, original, room, pos: at };
                    self.queue_quest_pickup(Some(client), &clone, Some(pickup));
                    body.items.push(clone);
                    // Queue a corpse inventory refresh.
                    body.upsert(guid, update);
                }
                None => {
                    let guid = clone.guid;
                    let fallback = clone.clone();
                    if let Some(pos) = self.drop_item_by(map, Some(client), clone, at, room, frame) {
                        out.dropped.push((original, guid, pos.0, pos.1));
                    } else {
                        self.cancel_item_replenish(&fallback);
                    }
                }
            }
        }
        if !body.items.is_empty() || body.refresh {
            self.corpses.push(CorpseInventory { guid: corpse_guid, owner_client: client, room, inventory: body });
        }
        out
    }

    /// Restore the saved list into a new corpse inventory of the owner's class. Start item skills
    /// at zero and send 0x22 for books and scrolls with the corpse marker already set. Register the
    /// body without a room only after all placements succeed. On failure free the items and
    /// preserve the saved list.
    pub(crate) fn load_corpse_items(
        &mut self, owner: usize, class_id: i32, corpse_guid: u32, records: &[SavedItem], saved_list: &[u8], ladder: bool,
    ) -> Option<Vec<Vec<u8>>> {
        let expansion = self.inventory(owner).expansion;
        let rotw = self.inventory(owner).rotw;
        let at = self.inventories.iter().position(|i| i.client == owner)?;
        let body = Inventory {
            client: owner,
            class_id: Some(class_id),
            expansion,
            rotw,
            player_guid: corpse_guid,
            skills: DEFAULT_ITEM_SKILLS.to_vec(),
            ..Inventory::default()
        };
        // The restore works on the client's inventory: the body stands in for the player's.
        let player = std::mem::replace(&mut self.inventories[at], body);
        let reported = self.unported.len();
        let restored = self.restore_loaded(owner, records, 0, corpse_guid);
        // The next save follows the body's first update pass, which clears the update flags.
        let loaded = self.inventories[at].items.clone();
        let body = &mut self.inventories[at];
        let stream = super::save::record_stream(records);
        for &(guid, _) in &body.updates {
            if let Some(item) = body.items.iter_mut().find(|i| i.guid == guid) {
                item.flags &= !super::pickup::END_OF_UPDATE_CLEARED_FLAGS;
                // Slot placement clears DISABLED. Compare with the saved bit before
                // applying the body's own equipment check, including on a second load.
                if disabled_on_body(item) && let Some(source) = restored.iter().find(|r| r.guid == guid) {
                    item.flags |= stream[source.record].flags & flag::DISABLED;
                }
            }
        }
        let live = self.unported.len() == reported && self.restored_items_match(owner, &restored, records, saved_list);
        self.inventories[at].items = loaded;
        if live {
            self.activate_restored_runewords(owner, ladder, &mut []);
        }
        let body = std::mem::replace(&mut self.inventories[at], player);
        if !live {
            for item in &body.items {
                self.cancel_item_replenish(item);
            }
            return None;
        }
        Some(self.register_loaded_body(owner, corpse_guid, body))
    }

    pub(crate) fn register_loaded_body(&mut self, owner: usize, corpse_guid: u32, mut body: Inventory) -> Vec<Vec<u8>> {
        for item in &mut body.items {
            if disabled_on_body(item) {
                item.flags |= flag::DISABLED;
                if body.primary_weapon == Some(item.guid) {
                    body.primary_weapon = None;
                }
            }
        }
        let mut direct = std::mem::take(&mut body.direct);
        for packet in &mut direct {
            if packet.len() == 12 && packet[0] == 0x22 && packet[3..7] == corpse_guid.to_le_bytes() {
                packet[11] = 1;
            }
        }
        self.corpses.push(CorpseInventory { guid: corpse_guid, owner_client: owner, room: None, inventory: body });
        direct
    }

    /// Take items as for a corpse but drop every clone near the player.
    pub(crate) fn drop_all_items(&mut self, map: &mut CollisionMap, client: usize, player_guid: u32, at: (i32, i32), room: Option<u32>, frame: u32) -> DeathItems {
        let mut out = DeathItems::default();
        for loc in std::iter::once(None).chain((0..=LAST_BODY_LOC).map(Some)) {
            let Some((original, clone)) = self.clone_death_item(client, player_guid, loc, frame, false) else { continue };
            let guid = clone.guid;
            let fallback = clone.clone();
            if let Some(pos) = self.drop_item_by(map, Some(client), clone, at, room, frame) {
                out.dropped.push((original, guid, pos.0, pos.1));
            } else {
                self.cancel_item_replenish(&fallback);
            }
        }
        out
    }

    /// Finish pending corpse inventory updates for the frame.
    pub(crate) fn end_corpse_frame(&mut self) {
        for corpse in &mut self.corpses {
            let inventory = &mut corpse.inventory;
            for &(guid, _) in &inventory.updates {
                if let Some(item) = inventory.items.iter_mut().find(|i| i.guid == guid) {
                    item.flags &= !super::pickup::END_OF_UPDATE_CLEARED_FLAGS;
                }
            }
            inventory.updates.clear();
            inventory.refresh = false;
        }
    }
}
