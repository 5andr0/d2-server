//! NPC trading, gambling, repairs, quest services, travel and hirelings.
//!
//! Transaction replies (0x2A) are immediate except for sales awaiting realm confirmation.
//! Gold and item changes follow in the frame's attribute
//! and inventory updates. Traders share store changes, but only the owner sees changes to a private
//! gamble inventory.
//!
//! Assumptions include sending stock as 0x9C action 0x0B on opening, drawing purchased copies from
//! the loot stream and spawning hirelings near the seller.
//! Refused menu items still lack a player-sourced drop message.

use std::sync::Arc;

use d2_gs::d2gs_messages::{ClientMessage, c2s};

use super::{Area, Game, LiveWorld, Peer, World};
use crate::{
    item::{
        cube::PAGE_CUBE,
        equip::{equip_action, find_best_body_loc},
        generate::{GenContext, Item, create_item_instance, flag, mode, stat},
        ground::LootData,
        pickup::{PAGE_INVENTORY, Picker, UPDATE_EQUIPPED, UPDATE_PUT_IN_BELT, UPDATE_PUT_IN_CONTAINER, find_grid_position, grid_cells},
        pickup::Update,
        serialize::{action, item_packet, item_unit_packet, shop_item_packet},
        tables::item_type,
    },
    monster::{
        ai::UnitId,
        live::combat::{
            item_bridge::{EquipmentMaxima, EquipmentSkills},
            npc_merc::{Hire, NpcView},
        },
    },
    npc::{
        CAIN_CLASSES, GAMBLE_CLASSES, HIRE_CLASSES, NO_TRADE_REFRESH, NpcTables, REPAIR_CLASSES, RESURRECT_CLASSES, TRADE_CLASSES,
        packets::{self, result},
        price::{self, PriceCtx},
        rolls,
        store::{self, NpcControl},
    },
    seed::Seed,
};

/// The collision mask a dropped quest reward avoids.
const REWARD_DROP_MASK: u16 = 0x3e01;
/// Unit types used in NPC interactions.
const UNIT_PLAYER: u8 = 0;
const UNIT_MONSTER: u8 = 1;
/// Menu selectors for 0x38.
const MENU_TRADE: u32 = 1;
const MENU_GAMBLE: u32 = 2;
const MENU_HIRE: u32 = 3;
/// The act towns of the travel menus (Levels.txt rows).
const LEVEL_ROGUE_ENCAMPMENT: i32 = 1;
const LEVEL_LUT_GHOLEIN: i32 = 40;
const LEVEL_KURAST_DOCKTOWN: i32 = 75;
const LEVEL_PANDEMONIUM_FORTRESS: i32 = 103;
const LEVEL_HARROGATH: i32 = 109;
/// Classes for Akara, Charsi, Larzuk and Anya's item and respec menus.
const CLASS_AKARA: i32 = 0x94;
const CLASS_CHARSI: i32 = 0x9a;
const CLASS_LARZUK: i32 = 0x1ff;
const CLASS_ANYA: i32 = 0x200;
/// Charsi imbues items with rare quality.
const QUALITY_RARE: i32 = 6;
/// Maximum distance on either axis for menu selection.
const MENU_RANGE: i32 = 0x32;
/// Carried gold allowance per character level.
const GOLD_PER_LEVEL: i32 = 10000;
/// Fixed stash capacity in gold.
const STASH_GOLD_LIMIT: i32 = 2_500_000;
/// Vendor price reduction stat.
const STAT_REDUCED_PRICES: u32 = 87;
/// Quest IDs and completion flag for hireling rewards.
const QUEST_SISTERS_BURIAL_GROUNDS: u8 = 2;
const QUEST_RESCUE_ON_MOUNT_ARREAT: u8 = 36;
const QUESTSTATE_COMPLETED: u8 = 0;
/// Town levels in act order for tracking departures and store refreshes.
const TOWNS: [u32; 5] = [1, 40, 75, 103, 109];
/// Repair result in the 0x2A transaction type byte.
const REPAIR_TRADE_TYPE: u8 = 1;
/// The 0x2A trade type of a sale and of a bought item.
const SALE_TRADE_TYPE: u8 = 3;
const BOUGHT_TRADE_TYPE: u8 = 4;
/// Shop removal action for 0x9C.
const ACTION_SHOP_REMOVE: u8 = 0x0C;
/// Sound played when identifying an item.
const SOUND_FREE_HOVER: u16 = 6;
/// The 0x2A trade type of a scroll put into a tome and of a stack buy into a carried stack.
const STACK_TRADE_TYPE: u8 = 5;
/// Bolt and arrow codes with special purchase placement rules.
const CODE_BOLTS: u32 = 0x2076_7163;
const CODE_ARROWS: u32 = 0x2076_7161;

/// The NPC state of the live world.
#[derive(Default)]
pub(super) struct NpcHost {
    pub(super) control: NpcControl,
    pub(super) tables: Option<Arc<NpcTables>>,
    /// Each client's area level at the last store refresh check.
    levels: Vec<Option<u32>>,
    /// Character level at the last gamble refresh check.
    char_levels: Vec<Option<u16>>,
    /// The NPC inventories' update lists: NPC class, unit GUID and the item GUIDs.
    updates: Vec<(i32, u32, Vec<u32>)>,
    /// Removed shared items stay available by GUID until all traders receive the update.
    removals: Vec<Removal>,
    /// Last purchase per client, used to validate gamble reveals.
    related: Vec<Option<u32>>,
}

/// Shared stock removed this frame, in its cursor state.
struct Removal {
    npc: u32,
    /// An offer queued before the purchase still takes precedence for this frame.
    pending_offer: bool,
    item: Item,
}

impl NpcHost {
    pub(super) fn has_shop_updates(&self) -> bool {
        !self.updates.is_empty()
    }

    pub(super) fn new(tables: Option<Arc<NpcTables>>) -> Self {
        Self {
            control: NpcControl::new(),
            tables,
            levels: Vec::new(),
            char_levels: Vec::new(),
            updates: Vec::new(),
            removals: Vec::new(),
            related: Vec::new(),
        }
    }

    fn init_npc_inventory(&mut self, seed: &mut Seed, expansion: bool, class: i32) {
        let Some(npc) = self.control.npc(class) else { return };
        if npc.hirelings_ready {
            return;
        }
        npc.hirelings_ready = true;
        if npc.hire.is_empty()
            && let Some(tables) = &self.tables
            && let Some((first, last)) = rolls::hire_names(&tables.hirelings, expansion, class)
        {
            npc.hire = rolls::init_hire_slots(seed, first, last);
        }
    }

    /// The greeting, hire menu and post-purchase list share the seller's rolls.
    pub(super) fn hire_list(&mut self, seed: &mut Seed, expansion: bool, class: i32) -> Vec<Vec<u8>> {
        if !HIRE_CLASSES.contains(&class) {
            return Vec::new();
        }
        let mut packets = vec![packets::merc_list_start()];
        self.init_npc_inventory(seed, expansion, class);
        let Some(tables) = &self.tables else { return packets };
        let Some((first, last)) = rolls::hire_names(&tables.hirelings, expansion, class) else { return packets };
        let Some(npc) = self.control.npc(class) else { return packets };
        let count = (i32::from(last) - i32::from(first) + 1).max(0) as usize;
        packets.extend(
            npc.hire.iter().take(count).filter(|slot| slot.offered && !slot.active).map(|slot| packets::merc_for_hire(slot.name, slot.seed)),
        );
        packets
    }
}

/// Find the first carried tome with matching prefixes, suffixes and automagic and a nonnegative
/// quantity below capacity. Return its GUID and remaining space.
fn find_book_with_space_for_scroll(inventory: &crate::item::pickup::Inventory, scroll: &Item, t: &crate::item::tables::ItemTables) -> Option<(u32, i32)> {
    if !t.is_a(scroll.class_id, item_type::SCROLL) {
        return None;
    }
    inventory.items.iter().find_map(|book| {
        let matching = book.item_type == item_type::BOOK
            && book.mode == mode::CONTAINER
            && book.page == PAGE_INVENTORY
            && book.prefixes == scroll.prefixes
            && book.suffixes == scroll.suffixes
            && book.auto_magic == scroll.auto_magic;
        if !matching {
            return None;
        }
        let quantity = crate::item::stack::current(book, stat::QUANTITY).max(0);
        let max = crate::item::stack::max_stack(t, book);
        (quantity < max).then(|| (book.guid, max - quantity))
    })
}

/// Prefer an equipped stack over a backpack stack when adding matching items. With no partial
/// stack, allow a full stack for automatic stacking or one item otherwise.
fn find_existing_stack_in_inventory(inventory: &crate::item::pickup::Inventory, item: &Item, t: &crate::item::tables::ItemTables) -> (Option<u32>, i32) {
    use crate::item::stack::{current, max_stack, stackables_equal};
    if !t.item(item.class_id).is_some_and(|r| r.stackable()) || !t.item_type_row(item.item_type).is_some_and(|r| r.autostack()) {
        return (None, 1);
    }
    let mut max = max_stack(t, item);
    let equipped = inventory.items.iter().filter(|i| i.mode == mode::EQUIPMENT);
    let stored = inventory.items.iter().filter(|i| i.mode == mode::CONTAINER && i.page == PAGE_INVENTORY);
    for other in equipped.chain(stored) {
        // Only matching stacks with room remaining qualify.
        if !stackables_equal(t, other, item) || current(other, stat::QUANTITY) >= max_stack(t, other) {
            continue;
        }
        let quantity = current(other, stat::QUANTITY);
        max = max_stack(t, other);
        if quantity < max {
            return (Some(other.guid), max - quantity);
        }
    }
    (None, max)
}

/// The player inputs of one command.
struct Who {
    picker: Picker,
    gold: i32,
    reduced_prices: i32,
    /// Quest record for this difficulty.
    quests: crate::quest::Record,
}

impl Who {
    fn quest(&self, quest: u8, state: u8) -> bool {
        crate::quest::get(&self.quests, quest, state)
    }
}

/// Reset carried gold to zero if the new total falls outside its limits.
fn change_gold(gold: &mut i32, level: i32, delta: i32) {
    let total = gold.wrapping_add(delta);
    *gold = if total < 0 || total > level.wrapping_mul(GOLD_PER_LEVEL) { 0 } else { total };
}

/// Keep the sale's terms and drop location even if the host replies on a later frame.
pub(super) struct SalePayment {
    item_guid: u32,
    price: i32,
    level: i32,
    act: u8,
    pos: (i32, i32),
    room: Option<u32>,
    expansion: bool,
}

impl SalePayment {
    /// The balance to save or pay, and the excess to drop only when paying.
    pub(super) fn payout(&self, mut gold: i32) -> (i32, i32) {
        if self.price <= 0 {
            return (gold, 0);
        }
        let limit = self.level.wrapping_mul(GOLD_PER_LEVEL);
        let accepted = if gold.wrapping_add(self.price) > limit { limit.wrapping_sub(gold).max(0) } else { self.price };
        if accepted > 0 {
            change_gold(&mut gold, self.level, accepted);
        }
        (gold, self.price.wrapping_sub(accepted))
    }
}

/// Use at least level one and add four to player levels above five.
fn imbue_level(player_level: i32) -> i32 {
    let level = player_level.max(1);
    if level > 5 { level + 4 } else { level }
}

impl LiveWorld {
    fn npc_data(&self) -> Option<(Arc<LootData>, Arc<NpcTables>)> {
        let loot = self.area.st.loot.as_ref()?;
        Some((Arc::clone(&loot.data), Arc::clone(self.npc.tables.as_ref()?)))
    }

    fn npc_who(&mut self, index: usize) -> Option<Who> {
        let (_, picker) = self.area.picker(&self.game, index)?;
        let inventory = self.area.st.loot.as_mut()?.inventory(index);
        let reduced_prices = inventory.item_stats.get(&STAT_REDUCED_PRICES).copied().unwrap_or(0);
        let gold = inventory.gold;
        let quests = self
            .area
            .quests()
            .and_then(|quests| quests.player_by_client(index).and_then(|player| crate::quest::session::player_record(quests, player)).copied())
            .unwrap_or_else(|| {
                let mut record = [0; 48];
                for (word, saved) in record.iter_mut().zip(&picker.quest_record) {
                    *word = *saved;
                }
                record
            });
        Some(Who { picker, gold, reduced_prices, quests })
    }

    /// Start the corpse value at one and add each non-gold item's buy price with 32-bit wrapping.
    /// Return `None` if price tables are unavailable.
    pub(super) fn corpse_items_value(&mut self, index: usize, items: &[Item]) -> Option<u32> {
        let (data, tables) = self.npc_data()?;
        let t = &data.tables;
        let who = self.npc_who(index)?;
        let quest = |q: u8, s: u8| who.quest(q, s);
        let ctx = PriceCtx { player_level: who.picker.level, reduced_prices: who.reduced_prices, difficulty: 3, quest: &quest };
        Some(items.iter().filter(|item| !t.is_a(item.class_id, item_type::GOLD)).fold(1u32, |total, item| {
            total.wrapping_add(price::transaction_cost(t, &tables, &ctx, item, 0x201, price::BUY) as u32)
        }))
    }

    fn npc_gold(&mut self, index: usize) -> i32 {
        self.area.st.loot.as_mut().map_or(0, |loot| loot.inventory(index).gold)
    }

    fn npc_reply(&mut self, index: usize, packet: &[u8]) {
        self.game.clients[index].queue_packet(packet);
    }

    /// Queue a transaction reply (0x2A) with the player's current gold balance.
    fn npc_transaction(&mut self, index: usize, result: u8, unit: i32, trade_type: u8) {
        let gold = self.npc_gold(index);
        self.npc_reply(index, &packets::transaction(result, gold, unit, trade_type));
    }

    /// Gold in the player's stash.
    fn gold_bank(&self, index: usize) -> i32 {
        self.area.st.units.iter().find(|unit| unit.client == Some(index)).and_then(|unit| unit.base_stats().get(&super::STAT_GOLDBANK).copied()).unwrap_or(0)
    }

    /// Check the combined balance, then spend carried gold before stash gold. An out-of-range stash
    /// balance resets to zero.
    fn npc_pay(&mut self, index: usize, level: i32, cost: i32) -> bool {
        let bank = self.gold_bank(index);
        let Some(loot) = self.area.st.loot.as_mut() else { return false };
        let inventory = loot.inventory(index);
        let carried = inventory.gold;
        if bank.wrapping_add(carried) < cost {
            return false;
        }
        if cost <= carried {
            change_gold(&mut inventory.gold, level, cost.wrapping_neg());
            return true;
        }
        change_gold(&mut inventory.gold, level, carried.wrapping_neg());
        let total = bank.wrapping_add(carried.wrapping_sub(cost));
        let next = if (0..=STASH_GOLD_LIMIT).contains(&total) { total } else { 0 };
        self.add_unit_stat(index, super::STAT_GOLDBANK, next.wrapping_sub(bank));
        true
    }

    /// Find the NPC in the player's current interaction.
    fn interacted_npc(&mut self, index: usize) -> Option<NpcView> {
        let (kind, guid) = self.area.st.loot.as_mut()?.inventory(index).interact?;
        if kind != UNIT_MONSTER {
            return None;
        }
        self.area.npc_view(guid)
    }

    /// Count players interacting with the NPC.
    fn npc_interactions(&self, guid: u32) -> usize {
        self.area.quests().map_or(0, |q| q.sessions.iter().filter(|s| s.0 == guid).count())
    }

    /// A 13-byte menu request requires an NPC within 50 subtiles on each axis. A confirmed respec
    /// arrives after the client closes the interaction, so an open dialog is optional.
    pub(super) fn npc_menu(&mut self, index: usize, packet: &[u8]) {
        if packet.len() != 0xD {
            return;
        }
        let Ok(ClientMessage::NpcTrade(c2s::NpcTrade { action: menu, npc_id: guid, item_id: param })) = ClientMessage::decode(packet) else {
            return;
        };
        let Some(npc) = self.area.npc_view(guid) else { return };
        let Some((_, at, room, _)) = self.area.npc_player(index) else { return };
        // Room coordinates can overlap across loaded acts. A missing room maps to Act I.
        let act = |room: Option<u32>| room.map_or(0, |id| self.area.st.map.room_act(id as usize));
        if act(room) != act(npc.room) || (at.0 - npc.pos.0).abs() > MENU_RANGE || (at.1 - npc.pos.1).abs() > MENU_RANGE {
            return;
        }
        // Require MonStats flag 9 and monster AI.
        if !npc.interacts || !npc.has_ai {
            return;
        }
        let single = self.npc_interactions(guid) == 1;
        match menu {
            MENU_TRADE if TRADE_CLASSES.contains(&npc.class) => {
                self.npc_move_state_1_to_2(index, guid);
                self.handle_trade_action(index, &npc, single, 0);
            }
            MENU_GAMBLE if GAMBLE_CLASSES.contains(&npc.class) => {
                self.npc_move_state_1_to_2(index, guid);
                self.handle_trade_action(index, &npc, single, 1);
            }
            MENU_TRADE | MENU_GAMBLE => {}
            MENU_HIRE => self.send_merc_for_hire_list(index, &npc),
            // The class branches: the item menus, the respec and the travel NPCs; any other
            // class returns 0 without a reply.
            other => {
                let _ = self.npc_item_menu(index, &npc, param) || self.npc_respec(index, &npc) || self.npc_travel(index, &npc, other);
            }
        }
    }

    /// Handle Charsi's imbue, Larzuk's socketing and Anya's personalization. Ignore a missing
    /// cursor item. A failed quest or item check sends 0x58 type 7 and drops the item. On success,
    /// clear the cursor, place the reworked copy in inventory or nearby, claim the reward and send
    /// type 6. Return true for any of the three NPCs.
    fn npc_item_menu(&mut self, index: usize, npc: &NpcView, item_guid: u32) -> bool {
        use crate::quest::{qs, real};
        type Check = fn(&crate::item::tables::ItemTables, &Item) -> bool;
        let (quest, check): (u8, Check) = match npc.class {
            CLASS_CHARSI => (real::TOOLS, store::valid_imbue_item),
            CLASS_LARZUK => (real::SIEGE, store::can_have_sockets),
            CLASS_ANYA => (real::BETRAYAL, store::can_be_named),
            _ => return false,
        };
        let Some((data, _)) = self.npc_data() else { return true };
        let t = &data.tables;
        let hand = self.area.st.loot.as_mut().and_then(|loot| {
            let inventory = loot.inventory(index);
            inventory.hand_item().map(|at| inventory.items[at].clone())
        });
        // Ignore requests whose GUID differs from the cursor item.
        let Some(item) = hand.filter(|item| item.guid == item_guid) else { return true };
        // Native socketing and personalization silently ignore unidentified items.
        // The usual refusal path would drop the cursor item.
        if self.area.st.rules.native_d2r && matches!(npc.class, CLASS_LARZUK | CLASS_ANYA) && item.flags & flag::IDENTIFIED == 0 {
            return true;
        }
        let Some(who) = self.npc_who(index) else { return true };
        if !who.quest(quest, qs::REWARD_AWAITS) || !check(t, &item) {
            self.npc_refuse_item(index, npc.guid);
            return true;
        }
        let player = who.picker.guid;
        let expansion = self.area.st.rules.expansion;
        let difficulty = self.difficulty;
        let closed_non_ladder = self.area.st.closed_non_ladder();
        let Some(loot) = self.area.st.loot.as_mut() else { return true };
        let reworked = if npc.class == CLASS_CHARSI {
            // Remove the original before generating the new item. Preserve the format and choose
            // flags 0x20 plus 4 for ethereal items or 2 otherwise.
            let ctx = GenContext {
                class_id: item.class_id,
                quality: QUALITY_RARE,
                file_index: item.file_index,
                flags: 0x20 | if item.flags & flag::ETHEREAL != 0 { 4 } else { 2 },
                // Use at least level one and add four above level five.
                item_level: imbue_level(who.picker.level),
                pos: item.pos,
                item_format: if expansion { 0x65 } else { 2 },
                expansion,
                difficulty,
                closed_non_ladder,
                source_class: None,
                source_is_player: false,
            };
            loot.clear_cursor_and_delete_item(index, player);
            let Some(mut imbued) = create_item_instance(t, &mut store::LootUnits(loot), &ctx) else {
                self.npc_flush_direct(index);
                self.npc_reply(index, &packets::item_accept(npc.guid, packets::ITEM_ACCEPT_REFUSED));
                return true;
            };
            if item.flags & flag::PLAYERNAME != 0 {
                imbued.flags |= flag::PLAYERNAME;
                imbued.named.name = item.named.name.clone();
            }
            loot.refresh_item_replenish(&imbued, self.game.frame);
            imbued
        } else {
            // Clone the item before removing the original.
            let mut copy = loot.clone_item(&item);
            loot.clear_cursor_and_delete_item(index, player);
            // Both services replace the original. The copy starts its own replenishment
            // interval even when there is no inventory space and it lands on the ground.
            loot.refresh_item_and_fillers_replenish(&copy, self.game.frame);
            if npc.class == CLASS_LARZUK {
                copy.flags |= flag::SOCKETED;
                let sockets = store::larzuk_socket_count(t, &mut copy);
                store::roll_socket_count(t, &mut copy, sockets);
            }
            copy
        };
        self.npc_flush_direct(index);
        let mut reworked = reworked;
        // Repair and identify the copy before inventory placement.
        store::repair_item(t, &mut reworked);
        reworked.flags |= flag::IDENTIFIED;
        reworked.page = PAGE_INVENTORY;
        if npc.class == CLASS_ANYA {
            // Apply personalization before placing the copy.
            reworked.flags |= flag::PLAYERNAME;
            let name = &self.game.clients[index].char_name;
            reworked.named.name = name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())].to_vec();
        }
        if let Err(rest) = self.area.place_in_inventory(index, &who.picker, reworked, t) {
            // Search nearby for a free spot and drop the item without a source.
            let frame = self.game.frame;
            if let Some(loot) = self.area.st.loot.as_mut() {
                let fallback = rest.clone();
                if loot.drop_item(&mut self.area.st.map, rest, who.picker.pos, who.picker.room, frame).is_none() {
                    loot.cancel_item_replenish(&fallback);
                }
            }
        } else {
            // Link the inventory refresh during the command so later room updates
            // precede it for both the owner and nearby players.
            crate::egress::frame::link_unit(&mut self.game, index);
        }
        self.npc_flush_direct(index);
        self.area.with_quests_queued(&mut self.game, |quests, _| {
            let Some(p) = quests.player_by_client(index) else { return };
            match npc.class {
                CLASS_CHARSI => crate::quest::a1q3::deactivate(quests, p),
                CLASS_LARZUK => crate::quest::a5q1::claim_reward(quests, p),
                _ => crate::quest::a5q4::claim_reward(quests, p),
            }
        });
        self.npc_reply(index, &packets::item_accept(npc.guid, packets::ITEM_ACCEPT_DONE));
        true
    }

    /// Refuse with 0x58 type 7 before dropping the cursor item.
    fn npc_refuse_item(&mut self, index: usize, npc_guid: u32) {
        self.npc_reply(index, &packets::item_accept(npc_guid, packets::ITEM_ACCEPT_REFUSED));
        let Some((player, at, room, _)) = self.area.npc_player(index) else { return };
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        let inventory = loot.inventory(index);
        let Some(hand) = inventory.hand_item().map(|at| inventory.items[at].guid) else { return };
        loot.drop_item_from_player(&mut self.area.st.map, index, player, at, room, &mut self.game, hand);
    }

    /// The loot's queued direct sends of `client` (0x42), sent at once.
    fn npc_flush_direct(&mut self, index: usize) {
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        let direct = std::mem::take(&mut loot.inventory(index).direct);
        for packet in direct {
            self.npc_reply(index, &packet);
        }
    }

    /// Akara grants an unclaimed Hell respec after Den of Evil completion. A pending reward resets
    /// skills and stats, plays sound 2 for the owner and consumes the reward. Return true for
    /// Akara.
    fn npc_respec(&mut self, index: usize, npc: &NpcView) -> bool {
        use crate::quest::{qs, real};
        if npc.class != CLASS_AKARA {
            return false;
        }
        let difficulty = self.difficulty;
        let awaits = self.area.with_quests_queued(&mut self.game, |quests, _| {
            let p = quests.player_by_client(index)?;
            if difficulty == 2
                && quests.qget(p, real::DEN, qs::COMPLETED)
                && !quests.qget(p, real::RESPEC, qs::REWARD_AWAITS)
                && !quests.qget(p, real::RESPEC, qs::COMPLETED)
            {
                quests.qset(p, real::RESPEC, qs::JUST_COMPLETED);
                quests.qset(p, real::RESPEC, qs::REWARD_AWAITS);
            }
            Some(quests.qget(p, real::RESPEC, qs::REWARD_AWAITS))
        });
        if awaits.flatten() == Some(true) {
            self.respec_player(index);
            self.area.with_quests_queued(&mut self.game, |quests, _| {
                if let Some(p) = quests.player_by_client(index) {
                    crate::quest::act1::deactivate_respec(quests, p);
                }
            });
        }
        true
    }

    /// Cain identifies equipped, inventory and cube items for 100 gold each. Identification is free
    /// when his rescue quest is complete or awaits a reward. Each item sends 0x9D action 0x15 and
    /// sound 6. Reply with 0x2A for success (3), invalid NPC (9) or insufficient funds (0xC).
    pub(super) fn npc_cain_identify(&mut self, index: usize, packet: &[u8]) {
        use crate::quest::{qs, real};
        if packet.len() != 5 {
            return;
        }
        let npc_guid = u32::from_le_bytes(packet[1..5].try_into().expect("checked length"));
        let npc = match (self.area.npc_view(npc_guid), self.interacted_npc(index)) {
            (Some(npc), Some(with)) if with.guid == npc.guid => npc,
            _ => return self.npc_transaction(index, result::BAD_NPC, -1, 0),
        };
        if !CAIN_CLASSES.contains(&npc.class) {
            return;
        }
        let Some(who) = self.npc_who(index) else { return };
        let is_identify_target = |item: &Item| {
            item.flags & flag::IDENTIFIED == 0
                && ((item.mode == mode::CONTAINER && (item.page == PAGE_INVENTORY || item.page == PAGE_CUBE))
                    || item.mode == mode::EQUIPMENT)
        };
        let count = self
            .area
            .st
            .loot
            .as_mut()
            .map_or(0i32, |loot| loot.inventory(index).items.iter().filter(|i| is_identify_target(i)).count() as i32);
        if count == 0 {
            return self.npc_transaction(index, result::BAD_NPC, -1, 0);
        }
        let free = who.quest(real::CAIN, qs::COMPLETED) || who.quest(real::CAIN, qs::REWARD_AWAITS);
        if !free && !self.npc_pay(index, who.picker.level, count.wrapping_mul(100)) {
            return self.npc_transaction(index, result::NO_GOLD, -1, 0);
        }
        let mut identified_equipped = false;
        if let Some(loot) = self.area.st.loot.as_mut() {
            let inventory = loot.inventory(index);
            let mut identified = Vec::new();
            for item in &mut inventory.items {
                if is_identify_target(item) {
                    item.flags |= flag::IDENTIFIED | flag::RELOAD;
                    item.flags &= !flag::DISABLED;
                    if item.mode == mode::EQUIPMENT {
                        identified_equipped = true;
                    }
                    identified.push(item.guid);
                }
            }
            for guid in identified {
                inventory.upsert(guid, Update::UnitEx(action::UPDATE_STATS));
                inventory.refresh = true;
                inventory.set_owner_sound(SOUND_FREE_HOVER);
            }
        }
        if identified_equipped {
            crate::item::stats::sync_players(&mut self.area.st, &self.game);
        }
        self.npc_transaction(index, result::IDENTIFIED, -1, 0);
    }

    /// Start travel during the menu command so a subsequent save sees the new act. Return true
    /// for a travel NPC even if travel was refused.
    fn npc_travel(&mut self, index: usize, npc: &NpcView, menu: u32) -> bool {
        use crate::quest::{Request, Target, real, session::take_requests, unit};
        // Class, menu must be zero, destination and (required quest, access quest) for forward trips.
        const TRAVEL: [(i32, bool, i32, Option<(u8, u8)>); 6] = [
            // Warriv, Act I to Act II: Sisters to the Slaughter.
            (0x9b, false, LEVEL_LUT_GHOLEIN, Some((real::ANDARIEL, real::ABLE_ACT2))),
            // Warriv, Act II back to Act I.
            (0xaf, false, LEVEL_ROGUE_ENCAMPMENT, None),
            // Meshif, Act II to Act III: The Seven Tombs.
            (0xd2, true, LEVEL_KURAST_DOCKTOWN, Some((real::TOMBS, real::ABLE_ACT3))),
            // Meshif, Act III back to Act II.
            (0x108, true, LEVEL_LUT_GHOLEIN, None),
            // Tyrael, Act IV to Act V (expansion): Terror's End.
            (0x16f, true, LEVEL_HARROGATH, Some((real::TERRORS_END, real::ABLE_ACT5))),
            // Cain, Act V back to Act IV.
            (0x208, true, LEVEL_PANDEMONIUM_FORTRESS, None),
        ];
        let Some(&(class, menu_zero, level, forward)) = TRAVEL.iter().find(|t| t.0 == npc.class) else { return false };
        if menu_zero && menu != 0 {
            return true;
        }
        if class == 0x16f && !self.area.st.rules.expansion {
            return true;
        }
        let Some(who) = self.npc_who(index) else { return true };
        if forward.is_some_and(|(gate, _)| !who.quest(gate, QUESTSTATE_COMPLETED)) {
            return true;
        }
        // Keep earlier requests out of the destination's room and quest processing.
        let Some(mut pending) = self.area.quests_mut().map(take_requests) else { return true };
        let mode = if forward.is_some() { 0 } else { 5 };
        let mut travel = vec![Request::Warp { client: index, level, mode, object: None }];
        if let Some((_, access)) = forward {
            // Reserve the traveler now. A parked warp holds the hook and waypoint until arrival.
            if !who.quest(access, QUESTSTATE_COMPLETED)
                && let Some(slot) = self.slots.get_mut(index).and_then(Option::as_mut)
            {
                slot.cutscene_pending = true;
            }
            let target = Target { guid: npc.guid, class, unit_type: unit::MONSTER, ..Target::default() };
            travel.push(Request::ActTransition { client: index, npc: target });
            travel.push(Request::EnableWaypoint { client: index, level });
        }
        let result = self.apply_quest_requests(travel);
        let quests = self.area.quests_mut().expect("travel restores quest state");
        pending.append(&mut quests.requests);
        quests.requests = pending;
        if let Err(error) = result {
            eprintln!("live world: NPC travel of client {index} to level {level}: {error}");
        }
        true
    }

    /// Advance the interaction from greeting to trading.
    fn npc_move_state_1_to_2(&mut self, index: usize, guid: u32) {
        if let Some(quests) = self.area.quests_mut() {
            quests.npc_move_state_1_to_2(guid, index);
        }
    }

    /// Handle the player's selected trading mode.
    fn handle_trade_action(&mut self, index: usize, view: &NpcView, single: bool, trade_mode: i32) {
        let Some((data, tables)) = self.npc_data() else { return };
        let Some(who) = self.npc_who(index) else { return };
        let player = who.picker.guid;
        {
            let Some(npc) = self.npc.control.npc(view.class) else { return };
            npc.trading = true;
            npc.guid = Some(view.guid);
        }
        self.process_npc_action(index, view, &who, trade_mode, &data, &tables);
        if NO_TRADE_REFRESH.contains(&view.class) {
            return;
        }
        let refill = single && trade_mode == 0 && self.npc.control.npc(view.class).is_some_and(|n| n.refill_pending);
        if refill {
            if let Some(npc) = self.npc.control.npc(view.class) {
                npc.refill_pending = false;
                npc.reset_proxy();
            }
            self.fill_npc_store(view, &who, &data, &tables);
            if let Some(npc) = self.npc.control.npc(view.class) {
                npc.store_filled = true;
            }
        }
        // Repair the store or private stock and queue vendor items for the frame's inventory
        // update.
        let Some(npc) = self.npc.control.npc(view.class) else { return };
        let listed: Vec<u32> = if trade_mode == 0 {
            npc.items.iter().map(|i| i.guid).collect()
        } else {
            match npc.proxy(player) {
                Some(proxy) => proxy.items.iter().map(|i| i.guid).collect(),
                None => return,
            }
        };
        let updates = self.link_shop_updates(view.class, view.guid);
        for guid in listed {
            if !updates.contains(&guid) {
                updates.push(guid);
            }
        }
    }
}

fn removal_packet(t: &crate::item::tables::ItemTables, item: &Item, gambling: bool) -> Option<Vec<u8>> {
    if !gambling && item.flags & flag::IDENTIFIED == 0 {
        return None;
    }
    item_packet(t, item, ACTION_SHOP_REMOVE, 0)
}

impl NpcHost {
    /// Resolve the audience immediately before this client's room walk. A second
    /// player can start trading after a purchase but before the room update.
    pub(super) fn stage_shop_updates(&mut self, area: &mut Area, index: usize, player: u32) {
        if !self.has_shop_updates() {
            return;
        }
        let Some(loot) = area.st.loot.as_ref() else { return };
        let Some((UNIT_MONSTER, guid)) = loot.inventories.iter().find(|inv| inv.client == index).and_then(|inv| inv.interact) else { return };
        if area.quests().and_then(|q| q.npc_session_state(guid, index)) != Some(2) {
            return;
        }
        let Some((class, _, listed)) = self.updates.iter().find(|u| u.1 == guid) else { return };
        if area.npc_view(guid).is_none() {
            return;
        }
        let Some(npc) = self.control.npc(*class) else { return };
        let t = &loot.data.tables;
        let removals = &self.removals;
        let gambling = npc.interactions.iter().find(|e| e.0 == player).is_some_and(|e| e.1);
        let proxy = npc.proxy(player);
        let mut packets: Vec<Vec<u8>> = listed
            .iter()
            .filter_map(|&item_guid| {
                let mut stock = npc.items.iter().chain(npc.proxies.iter().flat_map(|p| &p.items));
                let item = if let Some(item) = stock.find(|i| i.guid == item_guid) {
                    item
                } else {
                    let removed = removals.iter().find(|r| r.npc == guid && r.item.guid == item_guid)?;
                    if !removed.pending_offer {
                        return removal_packet(t, &removed.item, gambling);
                    }
                    &removed.item
                };
                let admitted = if gambling {
                    proxy.is_some_and(|p| p.items.iter().any(|i| i.guid == item_guid))
                } else {
                    item.flags & flag::IDENTIFIED != 0
                };
                admitted.then(|| shop_item_packet(t, item)).flatten()
            })
            .collect();
        // Each vendor refresh visits the trader's private list after the shared list.
        // Purchases stay on that list until the private stock is released.
        if let Some(proxy) = proxy {
            packets.extend(proxy.removals.iter().filter_map(|item| removal_packet(t, item, gambling)));
        }
        area.stage_shop_inventory(guid, index, packets);
    }
}

impl LiveWorld {
    /// Release frame updates after every client has walked the room.
    pub(super) fn npc_finish_updates(&mut self) {
        self.npc.updates.clear();
        self.npc.removals.clear();
    }

    /// Reveal only the player's last purchase. A five-byte confirmation must name an existing item.
    /// If still unidentified, enable it, refresh its stats and play sound 6.
    pub(super) fn npc_gamble_confirm(&mut self, index: usize, packet: &[u8]) {
        if packet.len() != 5 {
            return;
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("checked length"));
        if self.npc.related.get(index).copied().flatten() != Some(guid) {
            return;
        }
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        let inventory = loot.inventory(index);
        let Some(item) = inventory.items.iter_mut().find(|i| i.guid == guid) else { return };
        if item.flags & flag::IDENTIFIED != 0 {
            return;
        }
        item.flags |= flag::IDENTIFIED | flag::RELOAD;
        item.flags &= !flag::DISABLED;
        inventory.upsert(guid, Update::UnitEx(action::UPDATE_STATS));
        inventory.set_owner_sound(SOUND_FREE_HOVER);
    }

    /// Process the selected NPC action.
    fn process_npc_action(&mut self, index: usize, view: &NpcView, who: &Who, trade_mode: i32, data: &LootData, tables: &NpcTables) {
        let player = who.picker.guid;
        let Some(npc) = self.npc.control.npc(view.class) else { return };
        if trade_mode != 0 {
            if !npc.store.is_some_and(|s| s.gamble) {
                return;
            }
            npc.interaction(player).1 = true;
            // Create the player's private inventory on first use.
            if npc.proxy(player).is_none() {
                self.gamble_inventory(index, view, who, data, tables);
            }
            return;
        }
        if npc.store.is_none() {
            return;
        }
        npc.interaction(player).1 = false;
        let fill = !npc.store_filled;
        if fill {
            self.fill_npc_store(view, who, data, tables);
        }
        let Some(npc) = self.npc.control.npc(view.class) else { return };
        if fill {
            npc.store_filled = true;
        }
        if !npc.hirelings_ready {
            if HIRE_CLASSES.contains(&view.class) {
                self.npc.init_npc_inventory(self.rng.npc_control(), self.area.st.rules.expansion, view.class);
            }
            if let Some(npc) = self.npc.control.npc(view.class) {
                npc.hirelings_ready = true;
            }
        }
        let _ = index;
    }

    /// Fill the vendor's shared stock.
    fn fill_npc_store(&mut self, view: &NpcView, who: &Who, data: &LootData, tables: &NpcTables) {
        let Some(npc) = self.npc.control.npc(view.class) else { return };
        npc.last_tick = self.area.st.ai.host_tick();
        let Some(store) = npc.store else { return };
        let act = npc.act;
        let Some(vendor) = tables.vendors.get(store.vendor) else { return };
        let player_level = who.picker.level;
        let store_level = rolls::act_capped_level(self.difficulty, Some(act), player_level.wrapping_add(5));
        let expansion = self.area.st.rules.expansion;
        let mut host = StoreFill { world: self, view: *view, data, tables, expansion };
        rolls::fill_store(&mut host, &data.tables, vendor, store_level, player_level, if expansion { 0x65 } else { 2 });
    }

    /// Roll fourteen gamble items, repair them and place them unidentified in the player's private
    /// grid.
    fn gamble_inventory(&mut self, _index: usize, view: &NpcView, who: &Who, data: &LootData, tables: &NpcTables) {
        let player = who.picker.guid;
        let expansion = self.area.st.rules.expansion;
        let difficulty = self.difficulty;
        let closed_non_ladder = self.area.st.closed_non_ladder();
        let Some(npc) = self.npc.control.npc(view.class) else { return };
        npc.proxies.insert(0, store::GambleInventory { player, items: Vec::new(), removals: Vec::new() });
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        let items = &mut npc.proxies[0].items;
        let t = &data.tables;
        let mut place = |_: &mut crate::seed::Seed, roll: rolls::GambleRoll| -> bool {
            let mut ctx = store::template_context(roll.class, roll.quality, roll.level, expansion, difficulty, view.class);
            ctx.closed_non_ladder = closed_non_ladder;
            let Some(mut item) = store::create_from_template(loot, t, &ctx) else { return true };
            item.page = PAGE_INVENTORY;
            store::repair_item(t, &mut item);
            item.flags &= !flag::IDENTIFIED;
            store::place_in_grid(t, items, item, PAGE_INVENTORY).is_ok()
        };
        rolls::gamble_inventory(self.rng.npc_control(), t, tables, difficulty, expansion, who.picker.level, &mut place);
    }

    fn send_merc_for_hire_list(&mut self, index: usize, view: &NpcView) {
        for packet in self.npc.hire_list(self.rng.npc_control(), self.area.st.rules.expansion, view.class) {
            self.npc_reply(index, &packet);
        }
    }

    /// Validate a 17-byte purchase. Bit 31 requests a stack, the high word carries the client GUID
    /// and the low word the transaction type. A mismatched NPC gets 0x2A result 9.
    pub(super) fn npc_buy(&mut self, index: usize, packet: &[u8]) {
        if packet.len() != 0x11 {
            return;
        }
        let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("checked length"));
        let (npc_guid, item_guid, raw) = (word(1), word(5), word(9));
        let flags = raw & 0x7FFF_FFFF;
        let buy_mode = flags as u16 as i32;
        let stack_buy = raw & 0x8000_0000 != 0;
        let npc = match (self.area.npc_view(npc_guid), self.interacted_npc(index)) {
            (Some(npc), Some(with)) if with.guid == npc.guid => npc,
            _ => return self.npc_transaction(index, result::BAD_NPC, -1, 0),
        };
        self.buy_item(index, &npc, item_guid, buy_mode, stack_buy);
    }

    /// Buy a store or gamble item.
    fn buy_item(&mut self, index: usize, view: &NpcView, item_guid: u32, buy_mode: i32, mut stack_buy: bool) {
        let Some((data, tables)) = self.npc_data() else { return };
        let Some(who) = self.npc_who(index) else { return };
        let t = &data.tables;
        let player = who.picker.guid;
        let Some(npc) = self.npc.control.npc(view.class) else { return };
        let store = npc.store;
        // Look in shared stock for mode 0 and private stock for mode 2.
        let held = match buy_mode {
            price::BUY => npc.items.iter().find(|i| i.guid == item_guid).cloned(),
            price::GAMBLE => npc.proxy(player).and_then(|p| p.items.iter().find(|i| i.guid == item_guid).cloned()),
            _ => npc.items.iter().chain(npc.proxies.iter().flat_map(|p| &p.items)).find(|i| i.guid == item_guid).cloned(),
        };
        let Some(store_item) = held else {
            return self.npc_transaction(index, result::ITEM_GONE, item_guid as i32, 0);
        };
        let difficulty = self.difficulty;
        let quest = |q: u8, s: u8| who.quest(q, s);
        let ctx = PriceCtx { player_level: who.picker.level, reduced_prices: who.reduced_prices, difficulty: usize::from(difficulty), quest: &quest };
        let cost = price::transaction_cost(t, &tables, &ctx, &store_item, view.class, buy_mode);
        // Combine carried and stashed gold.
        let total_gold = who.gold.wrapping_add(self.gold_bank(index));
        if cost > total_gold {
            return self.npc_transaction(index, result::NO_GOLD, -1, 0);
        }
        if self.area.st.loot.as_mut().is_some_and(|loot| loot.inventory(index).hand_item().is_some()) {
            return self.npc_transaction(index, result::ITEM_GONE, -1, 0);
        }
        let permanent = store::npc_can_sell(t, &tables, store, difficulty, &store_item);
        if !permanent {
            stack_buy = false;
        }
        // Add a scroll to a matching tome with space.
        if t.is_a(store_item.class_id, item_type::SCROLL)
            && let Some((book, space)) = self.area.st.loot.as_mut().and_then(|loot| find_book_with_space_for_scroll(loot.inventory(index), &store_item, t))
        {
            let count = if stack_buy { total_gold.checked_div(cost).unwrap_or(0).min(space) } else { 1 };
            if !self.npc_pay(index, who.picker.level, count.wrapping_mul(cost)) {
                return self.npc_transaction(index, result::NO_GOLD, -1, 0);
            }
            self.add_item_quantity(index, player, book, count, t);
            self.remove_purchased_item_from_store(index, view.class, view.guid, &store_item, buy_mode, permanent);
            return self.npc_transaction(index, result::BOUGHT, book as i32, STACK_TRADE_TYPE);
        }
        let mut quantity = crate::item::stack::current(&store_item, stat::QUANTITY);
        let mut cost = cost;
        if stack_buy && t.item_type_row(store_item.item_type).is_some_and(|r| r.autostack()) {
            // The price of one (quantity 1, transaction type 0).
            let mut one = store_item.clone();
            one.set(stat::QUANTITY, 1);
            let one_cost = price::transaction_cost(t, &tables, &ctx, &one, view.class, price::BUY);
            let affordable = total_gold.checked_div(one_cost).unwrap_or(0);
            let found = self.area.st.loot.as_mut().map(|loot| find_existing_stack_in_inventory(loot.inventory(index), &store_item, t));
            let (stack, space) = found.unwrap_or((None, 1));
            let count = space.min(affordable);
            if let Some(stack) = stack {
                if count <= 0 || !self.npc_pay(index, who.picker.level, count.wrapping_mul(one_cost)) {
                    return self.npc_transaction(index, result::NO_GOLD, -1, 0);
                }
                self.remove_purchased_item_from_store(index, view.class, view.guid, &store_item, buy_mode, permanent);
                let Some(loot) = self.area.st.loot.as_mut() else { return };
                let Some(target) = loot.inventory(index).items.iter_mut().find(|i| i.guid == stack) else { return };
                target.set(stat::QUANTITY, target.stat(stat::QUANTITY).wrapping_add(count));
                let current = crate::item::stack::current(target, stat::QUANTITY);
                let packet = crate::item::stack::update_item_stats(stack, true, stat::QUANTITY, current as u32, 0);
                if let Some(unit) = self.player_unit_id(index) {
                    crate::monster::live::combat::item_bridge::sync_arms(&mut self.area.st, unit);
                }
                self.npc_reply(index, &packet);
                return self.npc_transaction(index, result::BOUGHT, stack as i32, STACK_TRADE_TYPE);
            }
            quantity = count.max(1);
            cost = quantity.wrapping_mul(one_cost);
        }
        let mut bought = false;
        loop {
            if bought && !stack_buy {
                return;
            }
            let Some(loot) = self.area.st.loot.as_mut() else { return };
            let gold_before = loot.inventory(index).gold;
            let bank_before = self.gold_bank(index);
            let Some(loot) = self.area.st.loot.as_mut() else { return };
            // Mark the new copy as a server item and clear its new flag. The source keeps its
            // magical flag through the 0x9C removal.
            let mut item = loot.clone_item(&store_item);
            let guid = item.guid;
            self.mark_store_item_cloned(view.class, player, store_item.guid);
            if stack_buy && t.item(item.class_id).is_some_and(|r| r.stackable()) && quantity != 0 {
                item.set(stat::QUANTITY, quantity);
            }
            if !self.npc_pay(index, who.picker.level, cost) {
                return self.npc_transaction(index, result::NO_GOLD, -1, 0);
            }
            // Remember which purchase 0x37 can reveal.
            self.set_related(index, Some(guid));
            item.mode = mode::CURSOR;
            let placed = self.place_bought_item(index, &who.picker, item, &mut stack_buy, bought, t);
            let Some(new_guid) = placed else {
                // Refund both balances and discard the copy if placement fails.
                if let Some(loot) = self.area.st.loot.as_mut() {
                    loot.inventory(index).gold = gold_before;
                }
                let bank = self.gold_bank(index);
                if bank != bank_before {
                    self.add_unit_stat(index, super::STAT_GOLDBANK, bank_before.wrapping_sub(bank));
                }
                if !bought {
                    self.npc_transaction(index, result::NO_ROOM, -1, 0);
                }
                return;
            };
            if let Some(loot) = self.area.st.loot.as_mut()
                && let Some(placed_item) = loot.inventory(index).items.iter().find(|i| i.guid == new_guid).cloned()
            {
                loot.refresh_item_and_fillers_replenish(&placed_item, self.game.frame);
            }
            // Placement refreshes the buyer before the vendor loses the original.
            crate::egress::frame::link_unit(&mut self.game, index);
            self.remove_purchased_item_from_store(index, view.class, view.guid, &store_item, buy_mode, permanent);
            self.npc_transaction(index, result::BOUGHT, new_guid as i32, BOUGHT_TRADE_TYPE);
            bought = true;
            // The stack buy repeats with the removed store item only while it is permanent.
            if !permanent {
                stack_buy = false;
            }
        }
    }

    /// Remember the player's most recent purchase.
    fn set_related(&mut self, index: usize, guid: Option<u32>) {
        if self.npc.related.len() <= index {
            self.npc.related.resize(index + 1, None);
        }
        self.npc.related[index] = guid;
    }

    /// Increase the tome quantity and immediately send 0x3E stat 0x46 followed by the skill
    /// quantity update (0x22).
    fn add_item_quantity(&mut self, index: usize, player: u32, book: u32, amount: i32, t: &crate::item::tables::ItemTables) {
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        let inventory = loot.inventory(index);
        let Some(item) = inventory.items.iter_mut().find(|i| i.guid == book) else { return };
        item.set(stat::QUANTITY, item.stat(stat::QUANTITY).wrapping_add(amount));
        let current = crate::item::stack::current(item, stat::QUANTITY);
        let snapshot = item.clone();
        let mut packets = vec![crate::item::stack::update_item_stats(book, true, stat::QUANTITY, current as u32, 0)];
        let queued = inventory.direct.len();
        inventory.update_book_skill_quantity(t, player, amount, &snapshot);
        packets.extend(inventory.direct.split_off(queued));
        for packet in packets {
            self.npc_reply(index, &packet);
        }
    }

    /// The original keeps its magical flag after cloning, including in its final shop update.
    fn mark_store_item_cloned(&mut self, class: i32, player: u32, guid: u32) {
        let Some(npc) = self.npc.control.npc(class) else { return };
        if let Some(item) = npc.items.iter_mut().find(|i| i.guid == guid) {
            item.flags |= crate::item::cube::FLAG_MAGICAL;
        } else if let Some(item) = npc.proxy_mut(player).and_then(|p| p.items.iter_mut().find(|i| i.guid == guid)) {
            item.flags |= crate::item::cube::FLAG_MAGICAL;
        }
    }

    fn remove_purchased_item_from_store(&mut self, index: usize, class: i32, npc_guid: u32, item: &Item, buy_mode: i32, permanent: bool) {
        let Some(player) = self.game.clients.get(index).map(|c| c.guid) else { return };
        let Some(npc) = self.npc.control.npc(class) else { return };
        let gamble = npc.store.is_some_and(|s| s.gamble);
        if gamble && buy_mode == price::GAMBLE
            && let Some(proxy) = npc.proxy_mut(player)
            && let Some(at) = proxy.items.iter().position(|i| i.guid == item.guid)
        {
            let mut removed = proxy.items.remove(at);
            removed.mode = mode::CURSOR;
            proxy.removals.push(removed);
            self.link_shop_updates(class, npc_guid);
        } else if !permanent && let Some(at) = npc.items.iter().position(|i| i.guid == item.guid) {
            let mut removed = npc.items.remove(at);
            removed.mode = mode::CURSOR;
            // Only a removal restores the previous page. A pending offer shows the item
            // on the cursor, even though it has already left the shared stock.
            let pending_offer = !self.queue_npc_item_update(class, npc_guid, removed.guid);
            if pending_offer {
                removed.page = crate::item::generate::PAGE_NONE;
            }
            self.npc.removals.push(Removal { npc: npc_guid, pending_offer, item: removed });
        }
    }

    /// Apply a purchase or sale to the wearer's effective stats while the previous
    /// limits are still available, even when another command follows in the same frame.
    fn sync_traded_equipment(&mut self, index: usize, unit: UnitId) {
        let limits = EquipmentMaxima::capture(&self.area.st.units[unit as usize]);
        crate::item::stats::sync_player(&mut self.area.st, unit, index);
        limits.rescale(&mut self.area.st.units[unit as usize], Some(&mut self.game));
        crate::monster::live::combat::item_bridge::sync_arms(&mut self.area.st, unit);
        crate::monster::live::combat::item_events::sync_player_item_events(&mut self.area.st, unit);
    }

    /// Try the belt, then an eligible equipment slot, then inventory for the first copy. Return the
    /// placed item's GUID.
    fn place_bought_item(
        &mut self,
        index: usize,
        picker: &Picker,
        mut item: Item,
        stack_buy: &mut bool,
        bought: bool,
        t: &crate::item::tables::ItemTables,
    ) -> Option<u32> {
        let guid = item.guid;
        item.flags |= store::FLAG_BOUGHT;
        let required_class = match t.item(item.class_id).map(|row| row.code()) {
            Some(CODE_ARROWS) => Some(b"bow "),
            Some(CODE_BOLTS) => Some(b"xbw "),
            _ => None,
        };
        let active_weapon = required_class
            .and_then(|_| self.player_unit_id(index))
            .and_then(|unit| self.area.with_ctx(|ctx| ctx.active_weapon_guid(unit)));
        let loot = self.area.st.loot.as_mut()?;
        let data = Arc::clone(&loot.data);
        let inventory = loot.inventory(index);
        // Every purchase attempts belt placement first, clearing any active cursor spell icon
        // before testing belt eligibility and applying owner item skills on success.
        inventory.send_stackable_usage_packets();
        if let Some(slot) = inventory.find_belt_slot(t, &item) {
            item.mode = mode::BELT;
            item.page = crate::item::generate::PAGE_NONE;
            item.pos = (slot, 0);
            item.body_loc = 0;
            let placed = item.clone();
            let displaced = crate::item::save::release_hand_item(inventory);
            let mut unported = Vec::new();
            inventory.update_item_skill(t, &data.skill_rules, picker.guid, true, &placed, &mut unported);
            inventory.upsert(guid, UPDATE_PUT_IN_BELT);
            inventory.items.push(item);
            inventory.class_id = Some(picker.class_id);
            loot.unported.extend(unported);
            if let Some(displaced) = displaced {
                loot.cancel_item_replenish(&displaced);
            }
            self.npc_flush_direct(index);
            return Some(guid);
        }
        // Failed belt placement ends the bulk purchase after this item.
        *stack_buy = false;
        self.npc_flush_direct(index);
        let loot = self.area.st.loot.as_mut()?;
        let inventory = loot.inventory(index);
        let try_equip = if let Some(required) = required_class {
            // With a free arm, the primary weapon must also be the active one.
            crate::item::stats::equipped_weapon(t, &inventory.items, inventory.primary_weapon)
                .filter(|weapon| Some(weapon.guid) == active_weapon)
                .and_then(|weapon| t.item(weapon.class_id))
                .is_some_and(|row| &row.0[0xC0..0xC4] == required)
        } else {
            inventory.primary_weapon.is_none() || !t.is_a(item.class_id, item_type::WEAPON)
        };
        if try_equip {
            let carried = inventory.items.clone();
            let wearer = picker.wearer();
            let loc = find_best_body_loc(t, &item, &carried, &wearer);
            if loc != 0 && equip_action(t, loc, &item, &carried, &wearer) == 1 {
                let before = EquipmentSkills::capture(inventory, t);
                item.place_on_body(loc);
                let placed = item.clone();
                inventory.class_id = Some(picker.class_id);
                inventory.upsert(guid, UPDATE_EQUIPPED);
                inventory.items.push(item);
                crate::item::stats::update_primary_weapon(t, inventory, &placed);
                if let Some(unit) = self.player_unit_id(index) {
                    self.sync_traded_equipment(index, unit);
                    self.area.apply_equipment_skills(&mut self.game, index, unit, before, None);
                }
                return Some(guid);
            }
        }
        if bought {
            return None;
        }
        let placed = self.area.place_in_inventory(index, picker, item, t).ok();
        self.npc_flush_direct(index);
        placed
    }

    pub(super) fn reward_item_in_inventory(&mut self, index: usize, code: u32, level: i32, quality: u8, must_drop: bool) -> bool {
        let act = self.client_act(index);
        let world = self.acts.get(usize::from(act)).and_then(Option::as_ref).map(|slot| &slot.world);
        let rewarded = self.area.reward_item_in_inventory(&self.game, world, index, code, level, quality, must_drop).is_some();
        self.npc_flush_direct(index);
        rewarded
    }
}

impl Area {
    /// Clear carried cursor flags (0x3F each) and use the first free inventory cell (0x9C action
    /// 4). Clearing the cursor also removes a held item. Return the reward if it does not fit.
    fn place_in_inventory(&mut self, index: usize, picker: &Picker, mut item: Item, t: &crate::item::tables::ItemTables) -> Result<u32, Item> {
        let guid = item.guid;
        let Some(loot) = self.st.loot.as_mut() else { return Err(item) };
        let data = Arc::clone(&loot.data);
        let inventory = loot.inventory(index);
        inventory.send_stackable_usage_packets();
        let Some((width, height)) = inventory.page_grid(t, picker.class_id, PAGE_INVENTORY) else { return Err(item) };
        let (width, height) = (usize::from(width), usize::from(height));
        let Some(row) = t.item(item.class_id) else { return Err(item) };
        let cells = grid_cells(t, inventory, width, height);
        let Some((x, y)) = find_grid_position(&cells, width, height, usize::from(row.inv_width()), usize::from(row.inv_height())) else { return Err(item) };
        item.mode = mode::CONTAINER;
        item.page = PAGE_INVENTORY;
        item.pos = (x as i32, y as i32);
        let placed = item.clone();
        let mut unported = Vec::new();
        inventory.update_item_skill(t, &data.skill_rules, picker.guid, true, &placed, &mut unported);
        // The reward leaves the cursor empty.
        let displaced = crate::item::save::release_hand_item(inventory);
        inventory.updates.push((guid, UPDATE_PUT_IN_CONTAINER));
        inventory.items.push(item);
        inventory.refresh = true;
        inventory.class_id = Some(picker.class_id);
        loot.unported.extend(unported);
        if let Some(displaced) = displaced {
            loot.cancel_item_replenish(&displaced);
        }
        Ok(guid)
    }

    /// Create an identified reward at full durability, using player level when `level` is zero. If
    /// inventory is full, drop required rewards on a clear nearby cell (mask 0x3e01, search limit
    /// 100) and discard optional rewards. Return the created item's code and GUID.
    pub(crate) fn reward_item_in_inventory(
        &mut self, game: &Game, world: Option<&World<'_>>, index: usize, code: u32, level: i32, quality: u8, must_drop: bool,
    ) -> Option<(u32, u32)> {
        let data = Arc::clone(&self.st.loot.as_ref()?.data);
        let t = &data.tables;
        let class_id = t.class_from_code(code)?;
        let (_, picker) = self.picker(game, index)?;
        let item_level = if level != 0 { level } else { picker.level };
        let rules = &self.st.rules;
        let mut ctx = store::template_context(class_id, i32::from(quality), item_level, rules.expansion, rules.difficulty, picker.class_id);
        ctx.closed_non_ladder = self.st.closed_non_ladder();
        ctx.source_is_player = true;
        let mut item = store::create_from_template(self.st.loot.as_mut()?, t, &ctx)?;
        let created = (item.code, item.guid);
        let max = crate::item::affix::max_durability(t, &item);
        if max > 0 {
            item.set(stat::DURABILITY, max);
        }
        item.page = PAGE_INVENTORY;
        // The created item is identified, so the placed branch has nothing left to identify.
        let item = match self.place_in_inventory(index, &picker, item, t) {
            Ok(guid) => {
                if let Some(loot) = self.st.loot.as_mut()
                    && let Some(placed) = loot.inventory(index).items.iter().find(|i| i.guid == guid).cloned()
                {
                    loot.refresh_item_and_fillers_replenish(&placed, game.frame);
                }
                return Some(created);
            }
            Err(item) => item,
        };
        if !must_drop {
            return None;
        }
        let world = world?;
        let act = crate::quest::act_of_level(world.town_level);
        let local = world.local_room(picker.room? as usize)?;
        let (base, count) = (world.room_base, world.rooms.len());
        let found = self.st.map.with_act_slice(base, count, act, |map| {
            crate::world::act45_live::find_spawnable_location(map, local, [picker.pos.0, picker.pos.1], 1, REWARD_DROP_MASK, 100)
        });
        if let Some((found_room, [x, y])) = found {
            let spot = (world.global_room(found_room) as u32, (x, y));
            let loot = self.st.loot.as_mut()?;
            loot.refresh_item_and_fillers_replenish(&item, game.frame);
            loot.drop_item_at(&mut self.st.map, None, item, spot, game.frame);
            loot.link_treasure(created.1, Some(crate::egress::frame::link_mark(game)));
        }
        // A required drop returns the created item even when the search exhausts all cells.
        Some(created)
    }
}

impl LiveWorld {
    /// Item IDs span all acts. Socket fillers are live units too, but only top-level items
    /// in the seller's inventory can be sold. Skip departed owners and inactive room saves.
    fn live_item_exists(&self, guid: u32) -> bool {
        fn contains(item: &Item, guid: u32) -> bool {
            item.guid == guid || item.socketed.iter().any(|child| contains(child, guid))
        }

        let active = |client: usize| self.slots.get(client).is_some_and(Option::is_some);
        let has_item = |items: &[Item]| items.iter().any(|item| contains(item, guid));
        let st = &self.area.st;
        let Some(loot) = &st.loot else { return false };
        if loot.items.iter().any(|ground| contains(&ground.item, guid))
            || loot.inventories.iter().any(|inv| active(inv.client) && has_item(&inv.items))
            || loot.corpses.iter().any(|body| active(body.owner_client) && has_item(&body.inventory.items))
            || loot.hirelings.iter().any(|merc| {
                has_item(&merc.inventory.items) && self.area.npc_hireling(merc.owner_client).is_some_and(|(id, _, _)| id == merc.guid)
            })
        {
            return true;
        }
        let summon = &st.combat.summon;
        if summon.equipment.iter().any(|(&id, items)| {
            has_item(items) && !summon.freed.contains(&id) && st.units.get(id as usize).is_some_and(|unit| unit.kind == u32::from(UNIT_MONSTER))
        }) {
            return true;
        }
        self.npc.control.npcs.iter().any(|npc| {
            has_item(&npc.items)
                || npc.proxies.iter().any(|p| has_item(&p.items))
                || npc.overflow.iter().any(|entry| matches!(entry, store::QueueEntry::Item(item) if contains(item, guid)))
        })
    }

    /// Sell a carried item, update scroll skills and resale stock, and drop any gold above the
    /// carry limit.
    pub(super) fn npc_sell(&mut self, index: usize, packet: &[u8]) {
        if packet.len() != 0x11 || self.slots[index].as_ref().is_none_or(|slot| slot.pending_sale.is_some()) {
            return;
        }
        let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("checked length"));
        let (npc_guid, item_guid) = (word(1), word(5));
        let sell_mode = u16::from_le_bytes([packet[9], packet[10]]);
        let Some((data, tables)) = self.npc_data() else { return };
        let t = &data.tables;
        let Some(who) = self.npc_who(index) else { return };
        let carried = self.area.st.loot.as_mut().and_then(|loot| loot.inventory(index).items.iter().find(|i| i.guid == item_guid).cloned());
        // A repeated sale of a deleted item is silent even when the NPC is wrong.
        if carried.is_none() && !self.live_item_exists(item_guid) {
            return;
        }
        let npc = match (self.area.npc_view(npc_guid), self.interacted_npc(index)) {
            (Some(npc), Some(with)) if with.guid == npc.guid => npc,
            _ => return self.npc_transaction(index, result::BAD_NPC, -1, 0),
        };
        // Verify that the player holds the item.
        let Some(mut item) = carried else {
            return self.npc_transaction(index, result::NOT_ALLOWED, -1, 0);
        };
        if u16::from(item.mode) != sell_mode || !store::sellable(t, &item) {
            return self.npc_transaction(index, result::BAD_NPC, -1, 0);
        }
        let quest = |q: u8, s: u8| who.quest(q, s);
        let ctx = PriceCtx { player_level: who.picker.level, reduced_prices: who.reduced_prices, difficulty: usize::from(self.difficulty), quest: &quest };
        let mut sell_price = price::transaction_cost(t, &tables, &ctx, &item, npc.class, price::SELL);
        // Gambling affects resale eligibility.
        let (gambling, store) = match self.npc.control.npc(npc.class) {
            Some(entry) => (entry.interaction(who.picker.guid).1, entry.store),
            None => (false, None),
        };
        // Cap the price and prepare the resale copy.
        let mut resale_placed: Option<u32> = None;
        if store::resellable(&tables, &item, gambling) && !store::npc_can_sell(t, &tables, store, self.difficulty, &item) {
            let cloned = self.area.st.loot.as_mut().map(|loot| loot.clone_item(&item));
            if let Some(mut resale) = cloned {
                // Making a resale copy marks the original magical, including in its removal packet.
                item.flags |= crate::item::cube::FLAG_MAGICAL;
                if let Some(carried) = self.area.st.loot.as_mut().and_then(|loot| loot.inventory(index).items.iter_mut().find(|i| i.guid == item_guid)) {
                    carried.flags |= crate::item::cube::FLAG_MAGICAL;
                }
                resale.mode = mode::CURSOR;
                let store_page = store::store_page(t, &resale);
                if store_page != store::PAGE_NONE
                    && let Some(entry) = self.npc.control.npc(npc.class)
                {
                    let resale_guid = resale.guid;
                    let placed = match store::place_in_grid(t, &mut entry.items, resale, store_page) {
                        Ok(()) => Some(resale_guid),
                        Err(retry) if store_page == store::PAGE_TRADE1 => {
                            store::place_in_grid(t, &mut entry.items, retry, store::PAGE_TRADE2).ok().map(|()| resale_guid)
                        }
                        Err(_) => None,
                    };
                    if let Some(resale_guid) = placed {
                        if let Some(placed_item) = entry.items.iter_mut().find(|i| i.guid == resale_guid) {
                            // Offer the identified copy as vendor stock.
                            placed_item.flags |= flag::IDENTIFIED;
                            let max_dur = crate::item::affix::max_durability(t, placed_item);
                            if max_dur > 0 {
                                placed_item.set(stat::DURABILITY, max_dur);
                            }
                            if t.item(placed_item.class_id).is_some_and(|r| r.stackable()) {
                                let max_stack = crate::item::stack::max_stack(t, placed_item);
                                placed_item.set(stat::QUANTITY, max_stack);
                            }
                            let resale_price = price::transaction_cost(t, &tables, &ctx, placed_item, npc.class, price::SELL);
                            if sell_price > resale_price {
                                sell_price = resale_price;
                            }
                        }
                        self.queue_npc_item_update(npc.class, npc.guid, resale_guid);
                        resale_placed = Some(resale_guid);
                    }
                }
            }
        }
        match item.mode {
            mode::CONTAINER => {
                if t.is_a(item.class_id, item_type::SCROLL) {
                    let skill = crate::item::stack::item_skill_id(t, &item);
                    self.apply_scroll_skill(index, who.picker.guid, skill, 1);
                } else if t.is_a(item.class_id, item_type::BOOK) {
                    let qty = crate::item::stack::current(&item, stat::QUANTITY);
                    if qty >= 0 {
                        let skill = crate::item::stack::item_skill_id(t, &item);
                        self.apply_scroll_skill(index, who.picker.guid, skill, qty);
                    }
                }
                // Send 0x9D with flag 0x20 and the previous page before deleting the item.
                let Some(removal) = item_unit_packet(t, &item, 5, 0x20, (UNIT_PLAYER, who.picker.guid)) else {
                    self.undo_resale_clone(npc.class, resale_placed);
                    return;
                };
                self.npc_reply(index, &removal);
                let Some(loot) = self.area.st.loot.as_mut() else {
                    self.undo_resale_clone(npc.class, resale_placed);
                    return;
                };
                loot.inventory(index).items.retain(|i| i.guid != item_guid);
                loot.cancel_item_replenish(&item);
            }
            mode::CURSOR => {
                let on_cursor = self
                    .area
                    .st
                    .loot
                    .as_mut()
                    .is_some_and(|loot| loot.inventory(index).hand_item().is_some_and(|at| loot.inventory(index).items[at].guid == item_guid));
                if !on_cursor {
                    self.undo_resale_clone(npc.class, resale_placed);
                    return self.npc_transaction(index, result::BAD_NPC, -1, 0);
                }
                if let Some(loot) = self.area.st.loot.as_mut() {
                    loot.clear_cursor_and_delete_item(index, who.picker.guid);
                }
                self.npc_flush_direct(index);
            }
            _ => {
                // Removing a belt relocates or drops excess potions. Potions in belt slots have no
                // body location, so discard the resale copy and return without 0x2A.
                let frame = self.game.frame;
                let before = self.area.st.loot.as_mut().and_then(|loot| {
                    let skills = EquipmentSkills::capture(loot.inventory(index), t);
                    loot.take_item_from_body_loc(index, item.body_loc, true).0.then_some(skills)
                });
                let Some(before) = before else {
                    self.undo_resale_clone(npc.class, resale_placed);
                    return;
                };
                self.npc_flush_direct(index);
                if let Some(loot) = self.area.st.loot.as_mut() {
                    loot.drop_ground_drops(&mut self.area.st.map, index, who.picker.pos, who.picker.room, frame);
                }
                if let Some(unit) = self.player_unit_id(index) {
                    self.sync_traded_equipment(index, unit);
                    self.area.apply_equipment_skills(&mut self.game, index, unit, before, None);
                }
                if let Some(loot) = self.area.st.loot.as_mut() {
                    loot.inventory(index).validate_skills = false;
                }
            }
        }
        let sale = SalePayment {
            item_guid,
            price: sell_price,
            level: who.picker.level,
            act: self.client_act(index),
            pos: who.picker.pos,
            room: who.picker.room,
            expansion: who.picker.expansion,
        };
        if self.clone_trigger.record_realm_sale(t, &item) {
            // A realm contribution is consumed. Keep normal pricing and removal flags, but
            // withdraw its copy before any trader can see or buy it.
            self.undo_resale_clone(npc.class, resale_placed);
            if self.clone_trigger.requires_confirmation() {
                self.slots[index].as_mut().expect("live seller").pending_sale = Some(sale);
                return;
            }
        }
        self.pay_sale(index, sale);
        self.diablo_clone_on_sale(t, &item);
    }

    /// Even a private purchase refreshes the vendor with an empty shared list.
    fn link_shop_updates(&mut self, class: i32, npc_guid: u32) -> &mut Vec<u32> {
        self.area.link_shop_inventory(&self.game, npc_guid);
        let updates = &mut self.npc.updates;
        let index = updates.iter().position(|u| u.0 == class).unwrap_or_else(|| {
            updates.push((class, npc_guid, Vec::new()));
            updates.len() - 1
        });
        &mut updates[index].2
    }

    /// Keep the first position for each GUID. Return whether this is its first update.
    fn queue_npc_item_update(&mut self, class: i32, npc_guid: u32, item_guid: u32) -> bool {
        let updates = self.link_shop_updates(class, npc_guid);
        if updates.contains(&item_guid) {
            return false;
        }
        updates.push(item_guid);
        true
    }

    /// Withdraw a staged resale copy and its pending shop update together.
    fn undo_resale_clone(&mut self, class: i32, resale_placed: Option<u32>) {
        let Some(guid) = resale_placed else { return };
        if let Some(entry) = self.npc.control.npc(class) {
            entry.items.retain(|i| i.guid != guid);
        }
        if let Some(update) = self.npc.updates.iter_mut().find(|u| u.0 == class) {
            update.2.retain(|&g| g != guid);
        }
    }

    /// Deduct the consumed scroll or book quantity. At zero, switch the selected right skill back
    /// to Attack if needed. Send the clamped quantity in 0x22.
    fn apply_scroll_skill(&mut self, index: usize, player_guid: u32, skill: i32, quantity_used: i32) {
        if skill < 0 {
            return;
        }
        let unit_id = self.area.st.units.iter().find(|u| u.client == Some(index)).map(|u| u.id);
        let mut packets = Vec::new();
        let mut reset_right = false;
        if let Some(loot) = self.area.st.loot.as_mut() {
            let data = Arc::clone(&loot.data);
            let inventory = loot.inventory(index);
            let Some(entry) = inventory.skills.iter_mut().find(|(id, _)| *id == skill) else { return };
            let mut next_qty = entry.1.wrapping_sub(quantity_used);
            let emptied = next_qty <= 0;
            if emptied {
                next_qty = 0;
            }
            entry.1 = next_qty;
            if emptied && inventory.hands.right == (crate::item::skill_select::Hand { skill, owner: crate::item::skill_select::OWN }) {
                let mut unported = Vec::new();
                inventory.server_select_skill(
                    &data.skill_rules,
                    player_guid,
                    false,
                    0,
                    crate::item::skill_select::OWN,
                    &mut packets,
                    &mut unported,
                );
                reset_right = true;
            }
            packets.push(crate::item::stack::update_item_skill(UNIT_PLAYER, player_guid, skill, next_qty as u8));
        }
        if reset_right && let Some(uid) = unit_id {
            self.area.st.combat.right_skill.insert(uid, 0);
        }
        for pkt in packets {
            self.npc_reply(index, &pkt);
        }
    }

    /// Consume the payment once, only for the connection which made the sale.
    pub fn finish_realm_sale(&mut self, peer: Peer, confirmed: bool) {
        let Some(index) = self.index(peer) else { return };
        let Some(sale) = self.slots[index].as_mut().and_then(|slot| slot.pending_sale.take()) else { return };
        if confirmed {
            self.pay_sale(index, sale);
        }
    }

    fn pay_sale(&mut self, index: usize, sale: SalePayment) {
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        let inventory = loot.inventory(index);
        let (balance, overflow) = sale.payout(inventory.gold);
        inventory.gold = balance;
        if overflow > 0
            && let Some(room) = sale.room
        {
            let map = &mut self.area.st.map;
            let previous = map.active_act.replace(sale.act);
            loot.spawn_gold_piles(map, sale.pos, room, sale.expansion, overflow);
            map.active_act = previous;
        }
        self.npc_transaction(index, result::SOLD, sale.item_guid as i32, SALE_TRADE_TYPE);
    }

    /// Bit 31 of the final word requests repair of all equipment.
    pub(super) fn npc_repair(&mut self, index: usize, packet: &[u8]) {
        if packet.len() != 0x11 {
            return;
        }
        let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("checked length"));
        let (npc_guid, item_guid, all) = (word(1), word(5), word(13) & 0x8000_0000 != 0);
        let npc = match (self.area.npc_view(npc_guid), self.interacted_npc(index)) {
            (Some(npc), Some(with)) if with.guid == npc.guid && REPAIR_CLASSES.contains(&npc.class) => npc,
            _ => return self.npc_transaction(index, result::BAD_NPC, -1, 0),
        };
        let Some((data, tables)) = self.npc_data() else { return };
        let t = &data.tables;
        let Some(who) = self.npc_who(index) else { return };
        let quest = |q: u8, s: u8| who.quest(q, s);
        let ctx = PriceCtx { player_level: who.picker.level, reduced_prices: who.reduced_prices, difficulty: usize::from(self.difficulty), quest: &quest };
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        let inventory = loot.inventory(index);
        if all {
            // Re-equipping appends to the carried list. Repair updates follow body slots instead.
            let mut targets = Vec::new();
            let mut cost = 0i32;
            for loc in 0..=12 {
                let Some(slot) = inventory.at_body_loc(loc) else { continue };
                let item = &inventory.items[slot];
                if store::needs_repair(t, item) {
                    cost = cost.wrapping_add(price::transaction_cost(t, &tables, &ctx, item, npc.class, price::REPAIR));
                    targets.push(item.guid);
                }
            }
            if cost != 0 {
                if !self.npc_pay(index, who.picker.level, cost) {
                    return self.npc_transaction(index, result::NO_GOLD, -1, 0);
                }
                for guid in targets {
                    self.repair_carried(index, guid, t);
                }
            }
            return self.npc_transaction(index, result::REPAIRED, -1, REPAIR_TRADE_TYPE);
        }
        let carried = inventory.items.clone();
        let Some(item) = carried.iter().find(|i| i.guid == item_guid) else {
            return self.npc_transaction(index, result::BAD_NPC, -1, 0);
        };
        if !price::can_be_repaired(t, item) {
            return self.npc_transaction(index, result::BAD_NPC, -1, 0);
        }
        let max = crate::item::affix::max_durability(t, item);
        let current = item.stat(stat::DURABILITY);
        if !store::needs_refill(t, item) {
            let (charged, full) = price::charged_state(item);
            if (!charged || full) && (max == 0 || current >= max) {
                return self.npc_transaction(index, result::BAD_NPC, -1, 0);
            }
        }
        let cost = price::transaction_cost(t, &tables, &ctx, item, npc.class, price::REPAIR);
        if self.npc_pay(index, who.picker.level, cost) {
            self.repair_carried(index, item_guid, t);
            return self.npc_transaction(index, result::REPAIRED, -1, REPAIR_TRADE_TYPE);
        }
        // Spend all carried gold on as much durability as it buys.
        let gold = self.npc_gold(index);
        if max > current && gold > 0 {
            let span = (max - current) as u32;
            let per_point = ((cost as u32).wrapping_shl(10) / span) as i32;
            let budget = (gold as u32).wrapping_shl(10) as i32;
            let broken = item.flags & store::FLAG_BROKEN != 0;
            if per_point > 0 && per_point < budget && !broken {
                let durability = (current.wrapping_add(budget / per_point)).min(max);
                if let Some(loot) = self.area.st.loot.as_mut() {
                    let inventory = loot.inventory(index);
                    change_gold(&mut inventory.gold, who.picker.level, gold.wrapping_neg());
                    if let Some(target) = inventory.items.iter_mut().find(|i| i.guid == item_guid) {
                        target.set(stat::DURABILITY, durability);
                    }
                }
                let packet = crate::item::stack::update_item_stats(item_guid, true, stat::DURABILITY, durability as u32, 0);
                self.npc_reply(index, &packet);
                return self.npc_transaction(index, result::REPAIRED, -1, REPAIR_TRADE_TYPE);
            }
        }
        self.npc_transaction(index, result::NO_GOLD, -1, 0)
    }

    /// Send durability updates immediately (0x3E). For a restored item, queue 0x7D and validate
    /// weapon skills after refreshing equipment and set bonuses.
    fn repair_carried(&mut self, index: usize, guid: u32, t: &crate::item::tables::ItemTables) {
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        let inventory = loot.inventory(index);
        let Some(at) = inventory.items.iter().position(|i| i.guid == guid) else { return };
        let before = (inventory.items[at].flags & flag::BROKEN != 0).then(|| EquipmentSkills::capture(inventory, t));
        let repaired = store::repair_item(t, &mut inventory.items[at]);
        if repaired.restored {
            if inventory.items[at].mode == mode::EQUIPMENT {
                let equipped = inventory.items[at].clone();
                crate::item::stats::update_primary_weapon(t, inventory, &equipped);
            }
            inventory.upsert(guid, Update::UnitEx(action::UPDATE_STATS));
            inventory.validate_skills = true;
        }
        let mut durability = None;
        for (id, value, layer) in repaired.sent {
            let packet = crate::item::stack::update_item_stats(guid, true, id, value as u32, layer as u16);
            if repaired.restored && id == stat::DURABILITY {
                durability = Some(packet);
            } else {
                self.npc_reply(index, &packet);
            }
        }
        if repaired.restored {
            if let (Some(unit), Some(before)) = (self.player_unit_id(index), before) {
                let limits = EquipmentMaxima::capture(&self.area.st.units[unit as usize]);
                crate::item::stats::recalc_equipment(&mut self.area.st, unit, index, None);
                limits.rescale(&mut self.area.st.units[unit as usize], Some(&mut self.game));
                crate::monster::live::combat::item_bridge::sync_arms(&mut self.area.st, unit);
                crate::monster::live::combat::item_events::sync_player_item_events(&mut self.area.st, unit);
                self.area.apply_equipment_skills(&mut self.game, index, unit, before, durability);
            } else if let Some(packet) = durability {
                self.npc_reply(index, &packet);
            }
            if let Some(loot) = self.area.st.loot.as_mut() {
                loot.inventory(index).validate_skills = false;
            }
        }
    }

    /// Quest rewards take the first available offer from an existing list. They do not
    /// charge the player or send a shop transaction.
    pub(super) fn hire_quest_merc(&mut self, index: usize, class: i32) {
        let Some(tables) = self.npc.tables.clone() else { return };
        let Some((_, _, _, level)) = self.area.npc_player(index) else { return };
        let Some(npc) = self.npc.control.npc(class) else { return };
        if npc.hire.is_empty() {
            return;
        }
        let expansion = self.area.st.rules.expansion;
        if let Some((_, _, dead)) = self.area.npc_hireling(index)
            && (expansion || !dead)
        {
            if expansion {
                self.reset_empty_hire_list(class, &tables);
            }
            return;
        }
        let difficulty = i32::from(self.difficulty);
        let Some(row) = rolls::hireling_entry(&tables.hirelings, expansion, class, difficulty) else { return };
        let count = (i32::from(row.name_last) - i32::from(row.name_first) + 1).max(0) as usize;
        let Some(slot) = npc.hire.iter_mut().take(count).find(|s| s.offered && !s.active) else {
            self.reset_empty_hire_list(class, &tables);
            return;
        };
        slot.active = true;
        let slot = *slot;
        self.npc_reply(index, &crate::quest::quest_special(2, slot.name.to_le_bytes().to_vec()));

        let Some(position) = self.area.quest_merc_position(index, row.class) else { return };
        let Some((hire, _)) = self.roll_hire(&tables, row.class, slot, level) else { return };
        let (guid, seed) = self.create_monster_unit();
        self.area.finish_merc_hire(index, &hire, guid, seed, position);
        self.area.npc_flush(&mut self.game);
        self.reset_empty_hire_list(class, &tables);
    }

    fn roll_hire(&self, tables: &NpcTables, class_id: i32, slot: rolls::HireSlot, level: i32) -> Option<(Hire, i32)> {
        let expansion = self.area.st.rules.expansion;
        let act = rolls::merc_act(&tables.hirelings, expansion, 0, slot.name);
        let roll = rolls::roll_merc_stats(&tables.hirelings, expansion, level, slot.seed, act, i32::from(self.difficulty))?;
        let hire = Hire {
            class_id,
            hireling_id: roll.id,
            name_id: slot.name,
            seed: slot.seed,
            level: roll.level,
            experience: roll.experience,
            skills_count: tables.skills.len() as i32,
        };
        Some((hire, roll.cost))
    }

    /// Validate the selected hireling and complete the hire.
    pub(super) fn npc_hire(&mut self, index: usize, packet: &[u8]) {
        if packet.len() != 9 {
            return;
        }
        let npc_guid = u32::from_le_bytes(packet[1..5].try_into().expect("checked length"));
        let name = u16::from_le_bytes([packet[5], packet[6]]);
        let npc = match (self.area.npc_view(npc_guid), self.interacted_npc(index)) {
            (Some(npc), Some(with)) if with.guid == npc.guid => npc,
            _ => return self.npc_transaction(index, result::BAD_NPC, -1, 0),
        };
        let Some(tables) = self.npc.tables.clone() else { return };
        let Some(who) = self.npc_who(index) else { return };
        let expansion = self.area.st.rules.expansion;
        let capped = rolls::act_capped_level(self.difficulty, crate::npc::act_of(npc.class), who.picker.level);
        if npc.class == 0x203 && !who.quest(QUEST_RESCUE_ON_MOUNT_ARREAT, QUESTSTATE_COMPLETED) {
            return self.npc_transaction(index, result::NOT_ALLOWED, -1, 0);
        }
        if npc.class == 0x96 && capped < 8 && !who.quest(QUEST_SISTERS_BURIAL_GROUNDS, QUESTSTATE_COMPLETED) {
            return self.npc_transaction(index, result::NOT_ALLOWED, -1, 0);
        }
        // Use the seller's hireling class and name range.
        let version = if expansion { 100 } else { 0 };
        let Some(range) = tables.hirelings.iter().find(|r| r.seller == npc.class && r.difficulty == 1 && r.version == version).copied() else {
            return self.npc_transaction(index, result::BAD_NPC, -1, 0);
        };
        if self.npc.control.npc(npc.class).is_none() {
            return self.npc_transaction(index, result::BAD_NPC, -1, 0);
        }
        if name < range.name_first || name > range.name_last {
            return self.npc_transaction(index, result::BAD_NPC, -1, 0);
        }
        let at = usize::from(name - range.name_first);
        let Some(slot) = self.npc.control.npc(npc.class).and_then(|n| n.hire.get(at).copied()) else {
            return self.npc_transaction(index, result::BAD_NPC, -1, 0);
        };
        if slot.name != name || slot.active {
            return self.npc_transaction(index, result::BAD_NPC, -1, 0);
        }
        let Some((hire, cost)) = self.roll_hire(&tables, range.class, slot, who.picker.level) else { return };
        if !self.npc_pay(index, who.picker.level, cost) {
            return self.npc_transaction(index, result::NO_GOLD, -1, 0);
        }
        // Failed placement keeps the payment, but leaves the offer and any current pet alone.
        let Some(position) = self.area.paid_merc_position(index, &npc, hire.class_id) else {
            return self.npc_transaction(index, result::SPAWN_FAILED, -1, 0);
        };
        let (guid, seed) = self.create_monster_unit();
        let slot = &mut self.npc.control.npc(npc.class).expect("validated seller").hire[at];
        slot.active = true;
        let Some(merc) = self.area.finish_merc_hire(index, &hire, guid, seed, position) else {
            slot.active = false;
            return self.npc_transaction(index, result::SPAWN_FAILED, -1, 0);
        };
        self.area.npc_flush(&mut self.game);
        self.send_merc_for_hire_list(index, &npc);
        self.npc_transaction(index, result::HIRED, merc as i32, 0);
        self.reset_empty_hire_list(npc.class, &tables);
    }

    fn reset_empty_hire_list(&mut self, class: i32, tables: &NpcTables) {
        let Some((first, last)) = rolls::hire_names(&tables.hirelings, self.area.st.rules.expansion, class) else { return };
        let count = (i32::from(last) - i32::from(first) + 1).max(0) as usize;
        let Some(entry) = self.npc.control.npc(class) else { return };
        if !entry.hire.iter().take(count).any(|s| s.offered && !s.active) {
            entry.hire.clear();
            entry.hirelings_ready = false;
            self.npc.init_npc_inventory(self.rng.npc_control(), self.area.st.rules.expansion, class);
        }
    }

    /// Revive a hireling on a five-byte request in expansion games.
    pub(super) fn npc_resurrect(&mut self, index: usize, packet: &[u8]) {
        if !self.area.st.rules.expansion || packet.len() != 5 {
            return;
        }
        let npc_guid = u32::from_le_bytes(packet[1..5].try_into().expect("checked length"));
        match (self.area.npc_view(npc_guid), self.interacted_npc(index)) {
            (Some(npc), Some(with)) if with.guid == npc.guid && RESURRECT_CLASSES.contains(&npc.class) => {}
            _ => return self.npc_transaction(index, result::BAD_NPC, -1, 0),
        }
        let Some((merc, level, _)) = self.area.npc_hireling(index) else {
            return self.npc_transaction(index, result::BAD_NPC, -1, 0);
        };
        let Some(who) = self.npc_who(index) else { return };
        if !self.npc_pay(index, who.picker.level, rolls::revive_cost(level)) {
            return self.npc_transaction(index, result::NO_GOLD, -1, 0);
        }
        let revived = self.area.resurrect_merc(Some(&mut self.game), index, merc);
        self.area.npc_flush(&mut self.game);
        self.npc_reply(index, &packets::merc_revive_cost(0xFFFF, 0));
        self.npc_transaction(index, result::HIRED, revived.map_or(-1, |guid| guid as i32), 0);
    }

    /// Discard the player's private gamble inventory and its items without sending a message.
    pub(super) fn npc_remove_proxy_inventory(&mut self, index: usize, npc_guid: u32) {
        let Some(player) = self.game.clients.get(index).map(|c| c.guid) else { return };
        let Some(class) = self.area.st.units.iter().find(|u| u.kind == u32::from(UNIT_MONSTER) && u.guid == npc_guid).map(|u| u.class_id) else { return };
        let Some(npc) = self.npc.control.npc(class) else { return };
        if npc.store.is_some_and(|s| s.gamble) {
            npc.proxies.retain(|p| p.player != player);
        }
    }

    /// End the departing player's NPC interaction.
    pub(super) fn npc_remove_player(&mut self, index: usize) {
        let Some(player) = self.game.clients.get(index).map(|c| c.guid) else { return };
        for npc in &mut self.npc.control.npcs {
            npc.remove_player(player);
        }
        self.set_related(index, None);
        if let Some(level) = self.npc.levels.get_mut(index) {
            *level = None;
        }
        if let Some(level) = self.npc.char_levels.get_mut(index) {
            *level = None;
        }
    }

    /// On a player level-up, queue a gamble refresh (action 4) at every trading NPC with a
    /// populated store.
    pub(super) fn npc_check_level_ups(&mut self) {
        let count = self.game.clients.len();
        if self.npc.char_levels.len() < count {
            self.npc.char_levels.resize(count, None);
        }
        for index in 0..count {
            let active = self.slots.get(index).is_some_and(Option::is_some);
            let new = active.then(|| self.game.clients[index].level);
            let old = self.npc.char_levels[index];
            self.npc.char_levels[index] = new;
            if let (Some(prev), Some(curr)) = (old, new)
                && curr > prev
            {
                store::refresh_gamble_for_all_npcs(&mut self.npc.control, u32::from(curr));
            }
        }
    }

    /// Act travel sets the client room directly. Follow each successful room change so the frame
    /// pass only checks subsequent moves, including a same-act departure from the destination.
    pub(super) fn npc_sync_client_level(&mut self, index: usize) {
        if self.npc.levels.len() <= index {
            self.npc.levels.resize(index + 1, None);
        }
        self.npc.levels[index] = self.npc_client_level(index);
    }

    /// Check ordinary level changes after movement, when the traveler has already left town.
    pub(super) fn npc_level_changes(&mut self) {
        let levels: Vec<Option<u32>> = (0..self.game.clients.len()).map(|index| self.npc_client_level(index)).collect();
        if self.npc.levels.len() < levels.len() {
            self.npc.levels.resize(levels.len(), None);
        }
        for index in 0..levels.len() {
            let (old, new) = (self.npc.levels[index], levels[index]);
            self.npc.levels[index] = new;
            let Some(old) = old else { continue };
            if Some(old) == new {
                continue;
            }
            let Some(act) = TOWNS.iter().position(|&town| town == old) else { continue };
            let left = levels.iter().enumerate().filter(|&(i, level)| self.slots.get(i).is_some_and(Option::is_some) && *level == Some(old)).count();
            self.update_npc_proxies_for_act(act as u8, left == 0);
        }
    }

    fn npc_client_level(&self, index: usize) -> Option<u32> {
        let room = self.game.clients.get(index)?.room?;
        self.room_level(room as usize).map(|level| level as u32)
    }

    /// Before quest disconnect callbacks, refresh NPC inventories for departures from towns in Acts
    /// I through IV. Harrogath is excluded.
    pub(super) fn npc_client_removed(&mut self, index: usize) {
        let Some(level) = self.npc_client_level(index) else { return };
        let Some(act) = TOWNS[..4].iter().position(|&town| town == level) else { return };
        let count = (0..self.game.clients.len())
            .filter(|&i| self.slots.get(i).is_some_and(Option::is_some) && self.npc_client_level(i) == Some(level))
            .count();
        self.update_npc_proxies_for_act(act as u8, count.saturating_sub(1) == 0);
    }

    /// Update the act's NPC inventories based on whether anyone remains in town.
    pub(super) fn update_npc_proxies_for_act(&mut self, act: u8, nobody: bool) {
        let tick = self.area.st.ai.host_tick();
        for at in 0..self.npc.control.npcs.len() {
            let npc = &self.npc.control.npcs[at];
            if npc.act != act || npc.store.is_none() || !npc.trading || !npc.store_filled {
                continue;
            }
            let (class, guid) = (npc.class, npc.guid);
            if nobody {
                let unit = guid.and_then(|guid| self.area.npc_view(guid)).filter(|view| view.class == class);
                let busy = unit.is_some_and(|view| self.npc_interactions(view.guid) != 0);
                let npc = &mut self.npc.control.npcs[at];
                match unit {
                    None => npc.reset_proxy(),
                    Some(_) if !busy => npc.reset_proxy(),
                    Some(_) => npc.refill_pending = true,
                }
            } else {
                let npc = &mut self.npc.control.npcs[at];
                if tick > npc.last_tick.wrapping_add(store::REFILL_MILLIS) {
                    npc.refill_pending = true;
                    npc.last_tick = tick;
                }
            }
        }
    }
}

/// Generate shared store stock for the live world.
struct StoreFill<'a> {
    world: &'a mut LiveWorld,
    view: NpcView,
    data: &'a LootData,
    tables: &'a NpcTables,
    expansion: bool,
}

impl rolls::StoreHost for StoreFill<'_> {
    fn control(&mut self) -> &mut crate::seed::Seed {
        self.world.rng.npc_control()
    }

    /// Generate a vendor item using the selected quality and item and player levels.
    fn generate(&mut self, code: u32, quality: i32, item_level: i32, player_level: i32) -> Option<u32> {
        let t = &self.data.tables;
        let difficulty = self.world.difficulty;
        let target = rolls::store_upgrade(self.world.rng.npc_control(), t, code, difficulty, self.expansion, item_level, player_level);
        let class = t.class_from_code(target)?;
        let mut quality = quality;
        let mut created = None;
        let mut retry = 0;
        while retry < 2 {
            let closed_non_ladder = self.world.area.st.closed_non_ladder();
            let loot = self.world.area.st.loot.as_mut()?;
            let mut accepted = None;
            for _ in 0..5 {
                let mut ctx = store::template_context(class, quality, item_level, self.expansion, difficulty, self.view.class);
                ctx.closed_non_ladder = closed_non_ladder;
                let item = store::create_from_template(loot, t, &ctx)?;
                if !store::cracked(self.tables, &item) {
                    accepted = Some(item);
                    break;
                }
            }
            let item = accepted?;
            if t.item(item.class_id).map(|r| r.code()) != Some(target) {
                quality = store::RETRY_QUALITY;
                retry += 1;
                continue;
            }
            created = Some(item);
            break;
        }
        let item = created?;
        let npc = self.world.npc.control.npc(self.view.class)?;
        store::stock_item(t, npc, item)
    }

    fn fill_quantity(&mut self, guid: u32) {
        let t = &self.data.tables;
        let Some(npc) = self.world.npc.control.npc(self.view.class) else { return };
        if let Some(item) = npc.items.iter_mut().find(|i| i.guid == guid)
            && let Some(row) = t.item(item.class_id)
        {
            item.set(stat::QUANTITY, row.max_stack());
        }
    }
}
