//! Handle ground item interactions and pickups. Check range, collision and quest restrictions
//! before moving an item to the cursor, equipment, belt or inventory. Split gold among eligible
//! party members and return overflow to the ground.

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::equip::{Wearer, equip_action, find_best_body_loc};
use super::generate::{Item, despawn_frame, mode, stat};
use super::ground::Loot;
use super::pickable::{Pickable, check_if_pickable};
use super::serialize::{self, action};
use super::stack::DEFAULT_ITEM_SKILLS;
use super::inventory_grid::Footprint;
use super::tables::{ItemTables, item_type};
use crate::monster::live::distance_between;
use crate::path::CollisionMap;

pub(crate) const UNIT_PLAYER: u8 = 0;
pub(crate) const UNIT_ITEM: u8 = 4;
/// Sound for the end of an animation.
const SOUND_END_ANIM: u16 = 1;
/// Sound for a refused pickup.
const SOUND_NOT_PICKABLE: u16 = 0x13;
/// Sound for inventory or gold overflow.
const SOUND_INVENTORY_FULL: u16 = 0x17;
/// Carry up to 10,000 gold per level.
const GOLD_PER_LEVEL: i32 = 10000;
/// Limits for spawning gold piles.
const MAX_GOLD_PILES: usize = 0x20;
const MAX_GOLD_PILE: u32 = 2_000_000_000;
/// Party ID for a solo player.
pub(crate) const NO_PARTY: u16 = 0xFFFF;
/// Use belt row 2 when equipment slot 8 is empty.
pub(crate) const NO_BELT_ROW: usize = 2;
pub(crate) const BELT_CELLS: i32 = 16;
/// Inventory page.
pub(crate) const PAGE_INVENTORY: u8 = 0;
/// Container and belt placement actions queued by pickup.
pub(crate) const UPDATE_PUT_IN_CONTAINER: Update = Update::Ex(action::PUT_IN_CONTAINER);
pub(crate) const UPDATE_PUT_IN_BELT: Update = Update::Ex(action::PUT_IN_BELT);
/// Cursor pickup action for 0x9C.
const UPDATE_PICKED_FROM_GROUND: Update = Update::Ex(action::PICKED_FROM_GROUND);
/// Equipped item update with player owner (0x9D action 6).
pub(crate) const UPDATE_EQUIPPED: Update = Update::UnitEx(action::EQUIP);
/// Clear these flags after sending a queued update.
pub(crate) const END_OF_UPDATE_CLEARED_FLAGS: u32 = 0x20 | 0x2 | 0x8 | 0x80 | 0x40 | 0x1 | 0x200 | 0x4_0000;

/// Queued item action for 0x9C or player-owned 0x9D. A reload uses action 0x15.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Update {
    Ex(u8),
    UnitEx(u8),
}

impl Update {
    pub(super) fn survives_drop(self) -> bool {
        matches!(self, UPDATE_PICKED_FROM_GROUND | UPDATE_PUT_IN_CONTAINER | super::trade::UPDATE_TAKEN_FROM_CONTAINER)
    }
}

/// Incoming command statuses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Status {
    Ok,
    BadData,
    BadParams,
    BadTarget,
}

/// Party member with a room on the picker's level, in party order.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PartyMember {
    pub(crate) client: usize,
    pub(crate) level: i32,
    /// Excludes dying and dead members.
    pub(crate) alive: bool,
}

/// The picking player.
#[derive(Clone, Debug)]
pub(crate) struct Picker {
    pub(crate) guid: u32,
    pub(crate) pos: (i32, i32),
    pub(crate) room: Option<u32>,
    /// Level determines the gold limit of 10,000 per level.
    pub(crate) level: i32,
    pub(crate) class_id: i32,
    pub(crate) expansion: bool,
    pub(crate) strength: i32,
    pub(crate) dexterity: i32,
    pub(crate) weapon_req_percent: i32,
    /// The current-difficulty quest record words.
    pub(crate) quest_record: Vec<u16>,
    /// Object interactions and pending quest cinematics live outside the inventory.
    pub(crate) world_busy: bool,
    pub(crate) alive: bool,
    pub(crate) party_id: u16,
    /// The other party members in the picker's level.
    pub(crate) party: Vec<PartyMember>,
}

impl Picker {
    pub(crate) fn wearer(&self) -> Wearer {
        Wearer {
            class_id: self.class_id, level: self.level, strength: self.strength, dexterity: self.dexterity,
            weapon_req_percent: self.weapon_req_percent, expansion: self.expansion,
        }
    }
}

/// The carried items of one player and its pending update state.
#[derive(Clone, Debug, Default)]
pub(crate) struct Inventory {
    pub(crate) client: usize,
    /// Native characters roll back a trade using item units, including a previously empty inventory.
    pub(crate) native: bool,
    /// Carried gold.
    pub(crate) gold: i32,
    /// The gold the client's vitals unit last took ([`Loot::sync_vitals_gold`]).
    pub(crate) gold_synced: i32,
    /// Belt (mode 2, slot in `pos.0`) and grid (mode 0, cell in `pos`) items.
    pub(crate) items: Vec<Item>,
    /// Pending item updates as `(guid, packet)` pairs.
    pub(crate) updates: Vec<(u32, Update)>,
    /// Request an inventory refresh.
    pub(crate) refresh: bool,
    pub(crate) sound: Option<u16>,
    pub(crate) sound_to_room: bool,
    /// Immediate replies (0x3E, 0x22 and 0x3F).
    pub(crate) direct: Vec<Vec<u8>>,
    /// Item skills and their available quantities.
    pub(crate) skills: Vec<(i32, i32)>,
    /// Primary weapon ID.
    pub(crate) primary_weapon: Option<u32>,
    /// Owner class for dual-wield component selection.
    pub(crate) class_id: Option<i32>,
    /// The player's stats from its items (`crate::item::stats::player_item_stats`).
    pub(crate) item_stats: std::collections::BTreeMap<u32, i32>,
    /// Breaking a set piece detaches the shared bonus until the next equipment recalculation.
    pub(crate) removed_set_bonus: Option<i16>,
    /// The selected skills (`crate::item::skill_select`).
    pub(crate) hands: super::skill_select::Hands,
    /// Area monster ID of the player's hireling.
    pub(crate) hireling: Option<u32>,
    /// Interaction target set when opening the cube.
    pub(crate) interact: Option<(u8, u32)>,
    /// The share of the player's state lists in `PlayerVitals::staminarecoverybonus`
    /// (`crate::item::belt_use::sync_buff_vitals`).
    pub(crate) buff_stamina_bonus: i32,
    /// Keep removed items until their final 0x9D update goes out, then delete them at frame end.
    pub(crate) removed: Vec<Item>,
    /// Weapon remembered for re-equipping after a throw.
    pub(crate) weapon_guid: Option<u32>,
    /// Validate weapon skills once the area has applied the new item stats.
    pub(crate) validate_skills: bool,
    /// Drop belt overflow near the player if inventory placement failed.
    pub(crate) ground_drops: Vec<Item>,
    /// Resolved interaction target for move permission checks.
    pub(crate) interact_target: InteractTarget,
    /// The player's unit GUID as the area set it before an item operation (the 0x22 / 0x23
    /// messages of a relocated item).
    pub(crate) player_guid: u32,
    /// Whether the area uses expansion rules.
    pub(crate) expansion: bool,
    /// Edition 3 is selected by native character admission, independently of expansion rules.
    pub(super) rotw: bool,
    /// Backup inventory and pending trade operations.
    pub(crate) trade: super::trade::TradeItems,
    /// Pending cutscene status used by busy and item movement checks.
    pub(crate) cutscene_pending: bool,
}

/// Interaction target for item movement checks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum InteractTarget {
    /// No interaction.
    #[default]
    None,
    /// Clear the missing interaction and deny the move.
    Missing,
    /// Check trade eligibility with the other player.
    Player,
    /// Check the monster's NPC state.
    Monster { npc_state: bool },
    /// Any other unit (an object, the cube item): the trade check without a trade partner.
    Other,
}

/// `(width, height)` footprint in grid cells for `class_id`.
pub(crate) fn item_footprint(tables: &ItemTables, class_id: i32) -> Option<(i32, i32)> {
    let row = tables.item(class_id)?;
    Some((i32::from(row.inv_width()), i32::from(row.inv_height())))
}

/// `(item index, footprint)` helpers on the player grid.
pub(crate) fn grid_cells(tables: &ItemTables, inv: &Inventory, width: usize, height: usize) -> Vec<bool> {
    page_cells(tables, inv, PAGE_INVENTORY, width, height)
}

/// The occupied cells of grid page `page` (inventory 0, trade 2, cube 3, stash 4).
pub(crate) fn page_cells(tables: &ItemTables, inv: &Inventory, page: u8, width: usize, height: usize) -> Vec<bool> {
    let mut cells = vec![false; width * height];
    for item in inv.items.iter().filter(|i| i.mode == mode::CONTAINER && i.page == page) {
        let Some(size) = item_footprint(tables, item.class_id) else { continue };
        for (x, y) in Footprint::new(item.pos, size).cells(width, height) {
            cells[y * width + x] = true;
        }
    }
    cells
}

fn rect_empty(cells: &[bool], width: usize, x: usize, y: usize, w: usize, h: usize) -> bool {
    (y..y + h).all(|cy| (x..x + w).all(|cx| !cells[cy * width + cx]))
}

/// Score placement using the column immediately left of the proposed footprint.
fn placement_score(cells: &[bool], width: usize, height: usize, col: usize, row: usize, w: usize, h: usize) -> u32 {
    let cell = |x: usize, y: usize| u32::from(cells[y * width + x]);
    let mut score = 0u32;
    if col > 0 {
        score += (row..row + h).map(|y| cell(col - 1, y)).sum::<u32>();
    } else {
        score = h as u32;
    }
    let right = col + w;
    if right < width {
        score += (row..row + h).map(|y| cell(right, y)).sum::<u32>();
    } else {
        score += h as u32;
    }
    if row > 0 {
        score += (col..right).map(|x| cell(x, row - 1)).sum::<u32>();
    } else {
        score += w as u32;
    }
    if row + h < height {
        score += (col..right).map(|x| cell(x, row + h)).sum::<u32>();
    } else {
        score += w as u32;
    }
    if score < ((w + h) * 2) as u32 { score } else { 0xFF }
}

/// Single-row items scan columns from the right. Taller items scan rows from the top. Keep the
/// first highest score and stop at 0xFF.
pub(crate) fn find_grid_position(cells: &[bool], width: usize, height: usize, w: usize, h: usize) -> Option<(usize, usize)> {
    if w == 0 || h == 0 {
        return None;
    }
    let mut best: Option<((usize, usize), u32)> = None;
    let visit = |x: usize, y: usize, best: &mut Option<((usize, usize), u32)>| -> bool {
        if cells[y * width + x] || x + w > width || y + h > height || !rect_empty(cells, width, x, y, w, h) {
            return false;
        }
        let score = placement_score(cells, width, height, x, y, w, h);
        if score > best.map_or(0, |(_, s)| s) {
            *best = Some(((x, y), score));
            return score == 0xFF;
        }
        false
    };
    if h == 1 {
        'outer: for x in (0..width).rev() {
            for y in (0..height).rev() {
                if visit(x, y, &mut best) {
                    break 'outer;
                }
            }
        }
    } else {
        'rows: for y in 0..height {
            for x in 0..width {
                if visit(x, y, &mut best) {
                    break 'rows;
                }
            }
        }
    }
    best.map(|(p, _)| p)
}

/// Check whether two potions share a type.
fn same_potion_type(tables: &ItemTables, a: i32, b: i32) -> bool {
    if a == b {
        return true;
    }
    let (Some(ra), Some(rb)) = (tables.item(a), tables.item(b)) else { return false };
    let groups: [&[&[u8; 4]]; 3] = [
        &[b"hp1 ", b"hp2 ", b"hp3 ", b"hp4 ", b"hp5 "],
        &[b"mp1 ", b"mp2 ", b"mp3 ", b"mp4 ", b"mp5 "],
        &[b"rvl ", b"rvs "],
    ];
    groups.iter().any(|codes| {
        let has = |code: u32| codes.iter().any(|c| u32::from_le_bytes(**c) == code);
        has(ra.code()) && has(rb.code())
    })
}

impl Inventory {
    /// Each inventory sound replaces the previous sound and its listener.
    pub(crate) fn set_owner_sound(&mut self, sound: u16) {
        self.sound = Some(sound);
        self.sound_to_room = false;
    }

    pub(crate) fn observer_sound(&self) -> Option<u16> {
        self.sound.filter(|_| self.sound_to_room)
    }

    pub(crate) fn trade_busy(&self) -> bool {
        self.hand_item().is_some() || self.interact.is_some() || self.cutscene_pending
    }

    pub(super) fn belt_cell(&self, slot: i32) -> Option<&Item> {
        self.items.iter().find(|i| i.mode == mode::BELT && i.pos.0 == slot)
    }

    /// Report whether the item can attempt automatic belt placement. Any item with a table row
    /// passes this gate; actual placement still requires a beltable 1x1 item and a slot from
    /// [`Self::find_belt_slot`].
    pub(crate) fn can_auto_belt(&self, tables: &ItemTables, item: &Item) -> bool {
        tables.item(item.class_id).is_some()
    }

    /// Use the capacity of the equipped belt or belts.txt row 2 without a belt.
    pub(crate) fn find_belt_slot(&self, tables: &ItemTables, item: &Item) -> Option<i32> {
        let row = tables.item(item.class_id)?;
        if !tables.item_type_row(item.item_type).is_some_and(|t| t.beltable()) || row.inv_width() != 1 || row.inv_height() != 1 {
            return None;
        }
        let line = self
            .items
            .iter()
            .find(|i| i.mode == mode::EQUIPMENT && i.body_loc == super::equip::body::BELT)
            .and_then(|b| tables.item(b.class_id))
            .map_or(NO_BELT_ROW, |r| usize::from(r.belt()));
        let boxes = i32::from(*tables.belt_boxes.get(line)?).min(BELT_CELLS);
        for column in 0..4 {
            if self.belt_cell(column).is_some_and(|other| same_potion_type(tables, item.class_id, other.class_id)) {
                let mut slot = column;
                while slot < boxes {
                    if self.belt_cell(slot).is_none() {
                        return Some(slot);
                    }
                    slot += 4;
                }
            }
        }
        if row.auto_belt() {
            return (0..4).find(|&slot| self.belt_cell(slot).is_none());
        }
        None
    }
}

impl Inventory {
    pub(crate) fn page_grid(&self, tables: &ItemTables, class: i32, page: u8) -> Option<(u8, u8)> {
        tables.inventory_grids.page(class, page, self.expansion, self.rotw)
    }

    fn pickup_blocked(&self) -> bool {
        // Native checkpoints and cancellation both use the pre-trade inventory.
        // Leave ground items in the room until a pickup can survive rollback.
        self.trade.native_backup.is_some() || self.trade_busy()
    }

    /// A pickup can reclaim an item dropped earlier this frame. Cursor and
    /// storage commands precede equipment and belt commands on the same item.
    fn queue_pickup(&mut self, guid: u32, update: Update) {
        if !self.native
            && let Some((_, pending)) = self.updates.iter_mut().find(|(g, _)| *g == guid)
            && pending.survives_drop()
        {
            if *pending != UPDATE_PICKED_FROM_GROUND && matches!(update, UPDATE_PICKED_FROM_GROUND | UPDATE_PUT_IN_CONTAINER) {
                *pending = update;
            }
        } else {
            self.updates.push((guid, update));
        }
        self.refresh = true;
    }
}

impl Loot {
    /// Bind an admitted native character before restoring carried items or corpses.
    pub(crate) fn set_native_inventory_owner(&mut self, client: usize, class: u8, edition: u8) -> Option<[u8; 2]> {
        let grid = self.data.tables.inventory_grids.native_backpack(class, edition)?;
        let inventory = self.inventory(client);
        inventory.class_id = Some(i32::from(class));
        inventory.expansion = edition != 1;
        inventory.rotw = edition == 3;
        Some(grid)
    }

    pub(crate) fn inventory(&mut self, client: usize) -> &mut Inventory {
        if let Some(i) = self.inventories.iter().position(|inv| inv.client == client) {
            return &mut self.inventories[i];
        }
        self.inventories.push(Inventory { client, skills: DEFAULT_ITEM_SKILLS.to_vec(), ..Inventory::default() });
        self.inventories.last_mut().expect("pushed")
    }

    /// Release collision, queue room removal and return the ground item.
    pub(crate) fn take_from_ground(&mut self, map: &mut CollisionMap, index: usize) -> Item {
        let ground = self.items.remove(index);
        self.unlink_treasure(ground.item.guid);
        super::drop_spot::unblock_item(map, ground.room.map(|r| r as usize), ground.item.pos);
        self.deleted.push((ground.room, UNIT_ITEM, ground.item.guid));
        ground.item
    }

    /// Handle a 0x16 item interaction. The caller tests intervening collision with mask 0x804.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn interact(
        &mut self,
        map: &mut CollisionMap,
        client: usize,
        picker: &Picker,
        unit_type: u32,
        guid: u32,
        to_cursor: bool,
        blocked: &dyn Fn(&CollisionMap, (i32, i32), (i32, i32)) -> bool,
    ) -> Status {
        if unit_type >= 6 {
            return Status::BadData;
        }
        if unit_type == u32::from(UNIT_PLAYER) && guid == picker.guid {
            return Status::BadParams;
        }
        if unit_type != u32::from(UNIT_ITEM) {
            self.unported.push((guid, "ServerInteractOrPick non-item targets"));
            return Status::Ok;
        }
        let Some(index) = self.find(guid).filter(|&i| self.items[i].item.mode == mode::GROUND) else {
            return Status::BadTarget;
        };
        let item_pos = self.items[index].item.pos;
        let distance = distance_between((picker.pos, 2), (item_pos, 1));
        if distance > 0x32 {
            return Status::BadTarget;
        }
        if distance > 4 || blocked(map, picker.pos, item_pos) {
            // Walk to the item and retry the interaction on arrival.
            self.walk_requests.push(super::walk::WalkRequest::interact(client, UNIT_ITEM, guid, to_cursor));
            return Status::Ok;
        }
        let bad = if to_cursor { self.pick_to_cursor(map, client, picker, guid) } else { self.pick_to_inventory(map, client, picker, guid) };
        if bad { Status::BadParams } else { Status::Ok }
    }

    /// Check pickup eligibility for this ground item.
    fn pickable(&mut self, client: usize, picker: &Picker, index: usize) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let item = &self.items[index].item;
        let carried = self.inventories.iter().find(|i| i.client == client).map_or(&[][..], |i| &i.items[..]);
        let corpses: Vec<&[Item]> =
            self.corpses.iter().filter(|c| c.owner_client == client).map(|c| c.inventory.items.as_slice()).collect();
        check_if_pickable(&data.tables, item, carried, &picker.quest_record, &corpses) == Pickable::Yes
    }

    /// Keep the item on the ground, notify clients of removal and queue a refresh (0x9C action 2)
    /// and refusal sound.
    fn get_item_page_for_unit(&mut self, client: usize, sound: u16, index: usize) {
        let ground = &mut self.items[index];
        self.deleted.push((ground.room, UNIT_ITEM, ground.item.guid));
        ground.item.page = super::generate::PAGE_NONE;
        ground.refresh = true;
        ground.revealed.clear();
        // Keep the surviving item in the room update pass so a fresh reveal
        // cannot precede the removal of its old ground representation.
        let guid = ground.item.guid;
        self.link_treasure(guid, None);
        self.inventory(client).set_owner_sound(sound);
    }

    /// Queue pickup event 4 for quest items.
    pub(super) fn quest_on_item_picked_up(&mut self, client: Option<usize>, item: &Item) {
        self.queue_quest_pickup(client, item, None);
    }

    pub(super) fn queue_quest_pickup(&mut self, client: Option<usize>, item: &Item, body: Option<super::ground::BodyPickup>) {
        if let Some(row) = self.data.tables.item(item.class_id)
            && row.quest()
        {
            self.quest_item_events.push(super::ground::QuestItemEvent {
                client,
                body,
                picked_up: true,
                guid: item.guid,
                class_id: item.class_id,
                code: item.code,
                quest_id: row.quest_id(),
                mode: item.mode,
                room: None,
                pos: item.pos,
            });
        }
    }

    /// Attempt a cursor pickup and return its result flag.
    fn pick_to_cursor(&mut self, map: &mut CollisionMap, client: usize, picker: &Picker, guid: u32) -> bool {
        if self.inventory(client).pickup_blocked() || picker.world_busy {
            return false;
        }
        self.inventory(client).send_stackable_usage_packets();
        let Some(index) = self.find(guid) else { return false };
        if self.items[index].item.mode != mode::GROUND {
            return true;
        }
        if !self.pickable(client, picker, index) {
            self.get_item_page_for_unit(client, SOUND_NOT_PICKABLE, index);
            return false;
        }
        if self.items[index].item.item_type == item_type::GOLD {
            // Cursor pickup queues its own room deletion before gold handling adds one.
            let ground = &self.items[index];
            self.deleted.push((ground.room, UNIT_ITEM, ground.item.guid));
            self.picking_gold(map, client, picker, index);
        } else {
            let mut item = self.take_from_ground(map, index);
            item.mode = mode::CURSOR;
            item.page = super::generate::PAGE_NONE;
            let picked = item.clone();
            let inventory = self.inventory(client);
            inventory.queue_pickup(item.guid, UPDATE_PICKED_FROM_GROUND);
            inventory.items.push(item);
            self.refresh_item_replenish(&picked, self.current_frame);
            self.quest_on_item_picked_up(Some(client), &picked);
        }
        self.inventory(client).set_owner_sound(SOUND_END_ANIM);
        false
    }

    /// Attempt an inventory pickup and return its result flag.
    pub(crate) fn pick_to_inventory(&mut self, map: &mut CollisionMap, client: usize, picker: &Picker, guid: u32) -> bool {
        if self.inventory(client).pickup_blocked() || picker.world_busy {
            return false;
        }
        let Some(index) = self.find(guid) else { return true };
        if self.items[index].item.mode != mode::GROUND {
            return true;
        }
        self.inventory(client).send_stackable_usage_packets();
        if !self.pickable(client, picker, index) {
            self.get_item_page_for_unit(client, SOUND_NOT_PICKABLE, index);
            return false;
        }
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        self.inventory(client).set_owner_sound(SOUND_END_ANIM);
        if self.items[index].item.item_type == item_type::GOLD {
            self.picking_gold(map, client, picker, index);
            // The command succeeds with the result flag still clear.
            return false;
        }
        if self.check_inventory_space(map, client, picker.guid, index) {
            return false;
        }
        let wearer = picker.wearer();
        let item = self.items[index].item.clone();
        let carried = self.inventory(client).items.clone();
        let loc = find_best_body_loc(tables, &item, &carried, &wearer);
        if loc != 0 {
            if equip_action(tables, loc, &item, &carried, &wearer) != 1 {
                return true;
            }
            let mut item = self.take_from_ground(map, index);
            item.place_on_body(loc);
            let picked = item.clone();
            let mut unported = Vec::new();
            let inventory = self.inventory(client);
            inventory.class_id = Some(picker.class_id);
            inventory.update_item_skill(tables, &data.skill_rules, picker.guid, true, &picked, &mut unported);
            inventory.queue_pickup(item.guid, UPDATE_EQUIPPED);
            inventory.items.push(item);
            // Update the primary weapon before synchronizing equipment stats and choosing the 0x9D
            // component.
            super::stats::update_primary_weapon(tables, inventory, &picked);
            self.unported.extend(unported);
            self.refresh_item_replenish(&picked, self.current_frame);
            self.quest_on_item_picked_up(Some(client), &picked);
            return false;
        }
        let beltable = tables.item_type_row(item.item_type).is_some_and(|t| t.beltable());
        let inventory = self.inventory(client);
        let belt_slot = if beltable && inventory.can_auto_belt(tables, &item) { inventory.find_belt_slot(tables, &item) } else { None };
        if let Some(slot) = belt_slot {
            let mut item = self.take_from_ground(map, index);
            item.mode = mode::BELT;
            item.page = super::generate::PAGE_NONE;
            item.pos = (slot, 0);
            let picked = item.clone();
            let mut unported = Vec::new();
            let inventory = self.inventory(client);
            inventory.update_item_skill(tables, &data.skill_rules, picker.guid, true, &picked, &mut unported);
            inventory.queue_pickup(item.guid, UPDATE_PUT_IN_BELT);
            inventory.items.push(item);
            self.unported.extend(unported);
            return false;
        }
        // Place in the inventory grid.
        let Some((width, height)) = inventory.page_grid(tables, picker.class_id, PAGE_INVENTORY) else {
            self.unported.push((guid, "inventory record of the player class"));
            return false;
        };
        let (width, height) = (usize::from(width), usize::from(height));
        let row = tables.item(item.class_id).expect("ground item row");
        let cells = grid_cells(tables, self.inventory(client), width, height);
        let Some((x, y)) = find_grid_position(&cells, width, height, usize::from(row.inv_width()), usize::from(row.inv_height())) else {
            self.get_item_page_for_unit(client, SOUND_INVENTORY_FULL, index);
            return false;
        };
        let mut item = self.take_from_ground(map, index);
        item.mode = mode::CONTAINER;
        item.page = PAGE_INVENTORY;
        item.pos = (x as i32, y as i32);
        let picked = item.clone();
        let mut unported = Vec::new();
        let inventory = self.inventory(client);
        // Update the owner's item skills.
        inventory.update_item_skill(tables, &data.skill_rules, picker.guid, true, &picked, &mut unported);
        inventory.queue_pickup(item.guid, UPDATE_PUT_IN_CONTAINER);
        inventory.items.push(item);
        self.unported.extend(unported);
        // Active charm bonuses follow carried items during stat synchronization.
        self.inventory(client).class_id = Some(picker.class_id);
        self.refresh_item_replenish(&picked, self.current_frame);
        self.quest_on_item_picked_up(Some(client), &picked);
        false
    }

    /// Reset gold to zero if the new total falls outside the carry limit.
    fn change_gold(&mut self, client: usize, level: i32, delta: i32) {
        let limit = level.wrapping_mul(GOLD_PER_LEVEL);
        let inventory = self.inventory(client);
        let total = inventory.gold.wrapping_add(delta);
        inventory.gold = if total < 0 || total > limit { 0 } else { total };
    }

    /// Split the amount into accepted gold and overflow.
    fn gold_calculations(&mut self, client: usize, level: i32, amount: i32) -> (i32, i32) {
        let limit = level.wrapping_mul(GOLD_PER_LEVEL);
        let current = self.inventory(client).gold;
        if current.wrapping_add(amount) > limit {
            let accepted = limit.wrapping_sub(current);
            (accepted, amount.wrapping_sub(accepted))
        } else {
            (amount, 0)
        }
    }

    /// Return the remainder after sharing gold.
    fn split_gold(&mut self, client: usize, picker: &Picker, amount: i32) -> i32 {
        // Count the picker and living party members on the same level.
        let alive = usize::from(picker.alive) + picker.party.iter().filter(|m| m.alive).count();
        if alive <= 1 {
            let (accepted, overflow) = self.gold_calculations(client, picker.level, amount);
            self.change_gold(client, picker.level, accepted);
            return overflow;
        }
        let share = amount / alive as i32;
        let mut rest = amount;
        if picker.alive {
            for member in &picker.party {
                let (accepted, overflow) = self.gold_calculations(member.client, member.level, share);
                self.change_gold(member.client, member.level, accepted);
                rest = rest.wrapping_add(overflow).wrapping_sub(share);
            }
        }
        let (accepted, overflow) = self.gold_calculations(client, picker.level, rest);
        self.change_gold(client, picker.level, accepted);
        overflow
    }

    /// Collect a ground gold pile.
    fn picking_gold(&mut self, map: &mut CollisionMap, client: usize, picker: &Picker, index: usize) {
        let cap = picker.level.wrapping_mul(GOLD_PER_LEVEL);
        let item_gold = self.items[index].item.stat(stat::GOLD);
        let player_gold = self.inventory(client).gold;
        let mut to_add = item_gold;
        let mut overflow = 0;
        if item_gold.wrapping_add(player_gold) > cap {
            to_add = cap.wrapping_sub(player_gold);
            overflow = item_gold.wrapping_sub(to_add);
        }
        // Generated and placed piles have no player owner.
        if picker.party_id != NO_PARTY {
            overflow = self.split_gold(client, picker, item_gold);
        } else {
            let inventory = self.inventory(client);
            if player_gold.wrapping_add(to_add) < 0 || player_gold.wrapping_add(to_add) > cap {
                inventory.gold = 0;
            } else {
                inventory.gold = player_gold.wrapping_add(to_add);
            }
        }
        // Release the cell before placing overflow piles so it can be reused.
        let removed = self.take_from_ground(map, index);
        self.cancel_item_replenish(&removed);
        if overflow > 0 {
            self.spawn_gold_on_ground(map, picker, overflow);
            self.inventory(client).set_owner_sound(SOUND_INVENTORY_FULL);
        }
    }

    /// Spawn piles of at most two billion gold near the offset cell and request 0x9C action 2 for
    /// each.
    fn spawn_gold_on_ground(&mut self, map: &mut CollisionMap, picker: &Picker, amount: i32) {
        let Some(room) = picker.room else { return };
        self.spawn_gold_piles(map, picker.pos, room, picker.expansion, amount);
    }

    /// Return the amount placed in each pile. Search from the previous pile's room and stop if no
    /// cell is free.
    pub(crate) fn spawn_gold_piles(&mut self, map: &mut CollisionMap, at: (i32, i32), room: u32, expansion: bool, amount: i32) -> Vec<i32> {
        let mut placed = Vec::new();
        let mut left = amount as u32;
        let mut current = super::ground::unit_room(map, Some(room), at);
        while left > 0 && placed.len() < MAX_GOLD_PILES {
            let pile = left.min(MAX_GOLD_PILE) as i32;
            left -= pile as u32;
            let Some((found, pos)) = super::drop_spot::gold_pile_spot(map, self.data.field.as_ref(), current, at) else { break };
            current = Some(found);
            let Some(guid) = self.place(map, *b"gld ", pos, super::ground::spot_room_id(map, Some(room), at, found), expansion, Some(pile)) else {
                self.unported.push((0, "DropSpawnGoldPiles gold base"));
                break;
            };
            if let Some(i) = self.find(guid) {
                // The lifetime depends on the amount in this pile after splitting.
                let ground = &mut self.items[i];
                ground.item.action_stamp = despawn_frame(&self.data.tables, &ground.item, self.current_frame);
                ground.refresh = true;
                self.link_treasure(guid, None);
            }
            placed.push(pile);
        }
        placed
    }

    /// Send pending removals from adjacent rooms.
    pub(crate) fn remove_packets(&self, rooms: &[u32]) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        for &room in rooms {
            // Process removals newest first in each room.
            for &(deleted_room, unit_type, guid) in self.deleted.iter().rev() {
                if deleted_room == Some(room) {
                    packets.push(ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type, unit_id: guid }).encode());
                }
            }
        }
        packets
    }

    /// Inventory precedes the player's mode. The event sound follows queued messages.
    pub(crate) fn player_update(&mut self, client: usize, player_guid: u32) -> crate::egress::frame::PlayerParts {
        let mut packets = self.updated_item_packets(client, player_guid);
        let inventory = self.inventory(client);
        if inventory.refresh {
            packets.push(ServerMessage::Relator1(s2c::Relator1 { unit_type: UNIT_PLAYER, unit_id: player_guid, ..Default::default() }).encode());
            packets.push(ServerMessage::Relator2(s2c::Relator2 { unit_type: UNIT_PLAYER, unit_id: player_guid, ..Default::default() }).encode());
        }
        let mut parts = crate::egress::frame::PlayerParts { items: packets, ..Default::default() };
        if let Some(sound) = inventory.sound {
            parts.sound.push(ServerMessage::PlaySound(s2c::PlaySound { unit_type: UNIT_PLAYER, unit_id: player_guid, sound }).encode());
        }
        parts
    }

    #[cfg(test)]
    pub(crate) fn player_packets(&mut self, client: usize, player_guid: u32) -> Vec<Vec<u8>> {
        let parts = self.player_update(client, player_guid);
        parts.items.into_iter().chain(parts.sound).collect()
    }

    /// Send each item followed by its socket fillers. Character loading can send this list
    /// separately.
    pub(crate) fn updated_item_packets(&mut self, client: usize, player_guid: u32) -> Vec<Vec<u8>> {
        self.updated_item_messages(client, player_guid).iter().map(ServerMessage::encode).collect()
    }

    /// The messages of [`Self::updated_item_packets`].
    pub(crate) fn updated_item_messages(&mut self, client: usize, player_guid: u32) -> Vec<ServerMessage> {
        let data = std::sync::Arc::clone(&self.data);
        let mut packets = Vec::new();
        let mut unported = Vec::new();
        let Some(inventory) = self.inventories.iter_mut().find(|inv| inv.client == client) else { return packets };
        if inventory.refresh {
            // Appending updates preserves insertion order, including during load.
            for &(guid, update) in &inventory.updates {
                // Other walkers use the current position until the owner receives
                // the pickup, even if the same item has already moved again.
                if update == UPDATE_PICKED_FROM_GROUND
                    && let Some(item) = inventory.items.iter_mut().find(|i| i.guid == guid)
                    && (!inventory.native || item.mode == mode::CURSOR)
                {
                    item.pos = (0, 0);
                }
                // Resolve the current location even when the item was dropped again.
                let item = inventory.items.iter().chain(&inventory.removed).find(|i| i.guid == guid);
                let item = match item {
                    Some(item) => item,
                    None if !inventory.native && update.survives_drop() => {
                        let Some(ground) = self.items.iter_mut().find(|g| g.item.guid == guid) else { continue };
                        // The owner's pickup clears the live coordinates even in ground mode.
                        // The room link and the collision stamp stay at the drop site.
                        if update == UPDATE_PICKED_FROM_GROUND {
                            ground.item.pos = (0, 0);
                        }
                        &ground.item
                    }
                    None => continue,
                };
                if let Some(message) = super::body::set_item_broken_message(item, update, (UNIT_PLAYER, player_guid)) {
                    packets.push(ServerMessage::SetItemState(message));
                    continue;
                }
                let packet = match update {
                    Update::Ex(item_action) => serialize::item_message(&data.tables, item, item_action, 0).map(ServerMessage::ItemWorld),
                    Update::UnitEx(item_action) => {
                        // Serialize a removed item with its previous page.
                        let taken;
                        let item = if item_action == serialize::action::REMOVE_FROM_CONTAINER {
                            taken = Item { page: item.previous_page, ..item.clone() };
                            &taken
                        } else {
                            item
                        };
                        serialize::item_unit_message(&data.tables, item, item_action, 0, (UNIT_PLAYER, player_guid)).map(|mut message| {
                            // Choose the equipment component for this player.
                            let dual = inventory.class_id.is_some_and(super::stats::can_dual_wield);
                            if let Some(component) = super::stats::item_component(&data.tables, &inventory.items, inventory.primary_weapon, dual, item) {
                                message.component = component;
                            }
                            ServerMessage::ItemOwned(message)
                        })
                    }
                };
                let oversized = || serialize::item_message_oversized(&data.tables, item);
                match packet {
                    Some(p) => packets.push(p),
                    None if oversized() => unported.push((guid, serialize::OVERSIZED_ITEM)),
                    None => unported.push((guid, "item serialization (affix stat lists)")),
                }
                // A shared deposit retires the whole tree. A cursor lift still
                // needs the fillers because the player keeps the parent.
                if inventory.native
                    && update == super::trade::UPDATE_TAKEN_FROM_CONTAINER
                    && matches!(item.previous_page, PAGE_INVENTORY | super::save::PAGE_STASH)
                    && item.flags & super::generate::flag::REMOVED != 0
                {
                    continue;
                }
                match serialize::socketed_item_messages(&data.tables, item, 0) {
                    Some(children) => packets.extend(children.into_iter().map(ServerMessage::ItemOwned)),
                    None if oversized() => unported.push((guid, serialize::OVERSIZED_ITEM)),
                    None => unported.push((guid, "item serialization (socket filler)")),
                }
            }
        }
        self.unported.extend(unported);
        packets
    }

    /// Gold bypasses attribute updates. Pass changes to the vitals comparison and keep them pending
    /// until the client has a vitals unit.
    pub(crate) fn sync_vitals_gold(&mut self, clients: &mut [crate::egress::frame::Client]) {
        for inventory in &mut self.inventories {
            if inventory.gold == inventory.gold_synced {
                continue;
            }
            let Some(vitals) = clients.get_mut(inventory.client).and_then(|client| client.unit.as_mut()) else {
                continue;
            };
            vitals.gold = inventory.gold as u32;
            inventory.gold_synced = inventory.gold;
        }
    }

    /// The carried gold the area changed itself (the death penalty and the dead body's gold):
    /// the inventory and the vitals unit already agree on it.
    pub(crate) fn set_synced_gold(&mut self, client: usize, gold: i32) {
        if let Some(inventory) = self.inventories.iter_mut().find(|inventory| inventory.client == client) {
            inventory.gold = gold;
            inventory.gold_synced = gold;
        }
    }

    /// Clear update flags and pending removals at frame end.
    pub(crate) fn end_frame(&mut self) {
        self.deleted.clear();
        self.finish_item_updates();
    }

    /// Finish item updates without consuming room deletions still due to other clients.
    pub(crate) fn finish_item_updates(&mut self) {
        // Clear the refresh flag after sending the item.
        for ground in &mut self.items {
            ground.refresh = false;
        }
        for inventory in &mut self.inventories {
            // Reset vacated body slots and transient flags before deleting removed items.
            for &(guid, update) in &inventory.updates {
                if let Some(item) = inventory.items.iter_mut().find(|i| i.guid == guid) {
                    if super::body::clears_body_loc(update, item.flags) {
                        item.body_loc = 0;
                    }
                    item.flags &= !END_OF_UPDATE_CLEARED_FLAGS;
                } else if !inventory.native && update.survives_drop()
                    && let Some(ground) = self.items.iter_mut().find(|g| g.item.guid == guid)
                {
                    ground.item.flags &= !END_OF_UPDATE_CLEARED_FLAGS;
                }
            }
            inventory.removed.clear();
            inventory.updates.clear();
            inventory.refresh = false;
            inventory.sound = None;
            inventory.sound_to_room = false;
        }
        self.end_corpse_frame();
        self.end_hireling_frame();
    }
}

/// Select an attribute update width (0x1D, 0x1E or 0x1F).
pub(crate) fn set_attribute(stat_id: u8, value: u32) -> Vec<u8> {
    if value < 0xFF {
        vec![0x1D, stat_id, value as u8]
    } else if value < 0xFFFF {
        let mut p = vec![0x1E, stat_id];
        p.extend_from_slice(&(value as u16).to_le_bytes());
        p
    } else {
        let mut p = vec![0x1F, stat_id];
        p.extend_from_slice(&value.to_le_bytes());
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_search_prefers_the_scored_corner_cells() {
        let (w, h) = (10, 4);
        let mut cells = vec![false; w * h];
        // 1x1: reverse columns and rows from the bottom right; the corner scores 2, ties keep the first.
        assert_eq!(find_grid_position(&cells, w, h, 1, 1), Some((9, 3)));
        // 2x3 scans rows from the top left: (0, 0) touches two edges (score 5 of perimeter 10).
        assert_eq!(find_grid_position(&cells, w, h, 2, 3), Some((0, 0)));
        cells[3 * w + 9] = true;
        // (9, 2) scores 2 (right edge + the item below) and (8, 3) scores 2 (the item right +
        // bottom edge): only a strictly higher score replaces, so the first visited (9, 2) stays.
        assert_eq!(placement_score(&cells, w, h, 9, 2, 1, 1), 2);
        assert_eq!(placement_score(&cells, w, h, 8, 3, 1, 1), 2);
        assert_eq!(find_grid_position(&cells, w, h, 1, 1), Some((9, 2)));
        let full = vec![true; w * h];
        assert_eq!(find_grid_position(&full, w, h, 1, 1), None);
    }

    #[test]
    fn set_attribute_widths_follow_the_value() {
        assert_eq!(set_attribute(14, 0xFE), [0x1D, 14, 0xFE]);
        assert_eq!(set_attribute(14, 0xFF), [0x1E, 14, 0xFF, 0]);
        assert_eq!(set_attribute(14, 0xFFFF), [0x1F, 14, 0xFF, 0xFF, 0, 0]);
    }
}
