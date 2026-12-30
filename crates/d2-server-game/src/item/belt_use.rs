//! Dispatch item spells for belt, storage and item targets. Queue direct replies immediately. Belt
//! moves and potion states follow in the next update pass.
//!
//! Books and scrolls use their first suffix to select a books.txt spell. Casts reduce the
//! associated skill quantity. Spells 6 and 9 store timed buffs in the area's [`UnitStates`]. The
//! area schedules their expiration and sends state updates.
//!
//! In expansion games, healing, thawing and antidote potions can target a hireling. Use its own
//! life bonus, states and regeneration timer. Unsupported effects leave the item in place.

use crate::egress::vitals::{
    self, GFX_HEALTHPOT, GFX_MANAPOT, PlayerVitals, PotionList, STATE_HEALTHPOT, STATE_MANAPOT, StateStat,
};

use super::calc::{self, ItemCalcContext};
use super::generate::{flag, mode};
use super::ground::Loot;
use super::pickup::{Status, UNIT_ITEM, UNIT_PLAYER, Update};
use super::serialize::{self, action};
use super::tables::item_type;
use crate::character::LAST_SENT_STAT;
use crate::egress::frame::Game;

use crate::monster::live::Unit;
use crate::monster::states::{StatList, StateRules, UnitStates};
use crate::seed::Seed;

/// Resolve spell, skill and icon from the first suffix for books and scrolls or from the base row
/// otherwise. Entries 12 through 30 have no callbacks.
pub(super) fn item_spell(tables: &super::tables::ItemTables, item: &super::generate::Item) -> Option<(i32, i32, Option<u8>)> {
    let (class_id, suffix) = (item.class_id, usize::from(item.suffixes[0]));
    let mut spell = -1;
    let mut skill = -1;
    let mut icon = None;
    if tables.is_a(class_id, item_type::BOOK) || tables.is_a(class_id, item_type::SCROLL) {
        if let (Some(&(book_icon, book_spell)), Some(&(_, book_skill))) = (tables.affix.book_spells.get(suffix), tables.affix.book_skills.get(suffix)) {
            spell = book_spell;
            skill = book_skill;
            // Read the book's spell icon as an unsigned byte.
            icon = Some(book_icon as u8);
        }
    }
    let row = tables.item(class_id)?;
    if spell <= 0 {
        spell = row.p_spell();
        if spell <= 0 {
            return None;
        }
        icon = Some(row.spell_icon());
    }
    if spell >= ITEM_SPELL_FUNCS || spell > spell::EXPLOSIVE_POTION {
        return None;
    }
    Some((spell, skill, icon))
}

/// Number of spell dispatch entries.
const ITEM_SPELL_FUNCS: i32 = 0x1F;
/// Consumable effect spell.
const SPELL_CONSUMABLE: i32 = 3;
/// Additional item spell IDs.
pub(super) mod spell {
    /// Identify uses a cursor before applying the spell.
    pub(crate) const IDENTIFY: i32 = 1;
    pub(crate) const TOWN_PORTAL: i32 = 2;
    pub(crate) const SIMPLE: i32 = 4;
    pub(crate) const PERCENT_RESTORATION: i32 = 5;
    pub(crate) const REFRESH_BUFF_STATES: i32 = 6;
    pub(crate) const OPEN_CUBE: i32 = 7;
    pub(crate) const ADD_ITEM_VALUE_TO_STAT: i32 = 8;
    pub(crate) const TIMED_BUFF_STATS: i32 = 9;
    pub(crate) const FIREBALL: i32 = 10;
    pub(crate) const EXPLOSIVE_POTION: i32 = 11;
}
/// Skill points, stamina, experience, gold, stamina recovery and item value stats.
const STAT_NEWSKILLS: u32 = 5;
const STAMINA: u32 = 10;
const MAXSTAMINA: u32 = 11;
const EXPERIENCE: u32 = 13;
const GOLD: u32 = 14;
const GOLDBANK: u32 = 15;
const STAMINARECOVERYBONUS: u32 = 28;
const VALUE: u32 = 71;
/// Monster unit type.
const UNIT_MONSTER: u32 = 1;
/// Blood Golem monster class ID.
const BLOOD_GOLEM: i32 = 0x122;
/// Failure sound for casting a town portal in town.
const SOUND_TOWN_PORTAL_FAILED: u16 = 0x18;
/// Refusal sound for a quest consumable.
const SOUND_QUEST_ITEM_REFUSED: u16 = 0x13;
/// Carried gold limit per character level and the stash gold limit.
const GOLD_PER_LEVEL: i64 = 10_000;
const STASH_GOLD_LIMIT: i64 = 2_500_000;
/// Potion of Life grants 20 maximum life in fixed-point units.
const POTION_OF_LIFE_MAXHP: i32 = 0x1400;
/// Quest IDs for 0x5D alerts with flags 2.
const QUESTINT_RADAMENTS_LAIR: u8 = 8;
const QUESTINT_THE_GOLDEN_BIRD: u8 = 0x12;
const QUESTINT_PRISON_OF_ICE: u8 = 0x21;
/// Stats used by consumable effects.
mod unit_stat {
    pub(crate) const ENERGY: i32 = 1;
    pub(crate) const VITALITY: i32 = 3;
    pub(crate) const HITPOINTS: i32 = 6;
    pub(crate) const MAXHP: i32 = 7;
    pub(crate) const MANA: i32 = 8;
    pub(crate) const MAXMANA: i32 = 9;
    pub(crate) const STAMINA: i32 = 10;
    pub(crate) const MAXSTAMINA: i32 = 11;
    pub(crate) const LEVEL: i32 = 12;
    pub(crate) const MANARECOVERY: i32 = 26;
    pub(crate) const HPREGEN: i32 = 74;
}

/// The drinking player.
pub(crate) struct Drinker<'a> {
    pub(crate) guid: u32,
    /// Player class ID.
    pub(crate) class_id: i32,
    /// The player's nonzero full and base stats by ID (carried gold included in both). Life, mana,
    /// stamina and their maxima read `vitals` instead.
    pub(crate) stats: std::collections::BTreeMap<u32, i32>,
    pub(crate) base_stats: std::collections::BTreeMap<u32, i32>,
    /// The most experience the player's class can hold.
    pub(crate) experience_cap: u32,
    /// Whether expansion rules apply.
    pub(crate) expansion: bool,
    /// Player seed shared by formula draws and the double-potion roll.
    pub(crate) seed: &'a mut Seed,
    pub(crate) vitals: &'a mut PlayerVitals,
    /// Current game frame.
    pub(crate) frame: u32,
    /// Whether the player is in town or Uber Tristram.
    pub(crate) in_town: bool,
    /// An interaction with a present player blocks item use even before trade acceptance.
    pub(crate) trade_blocks_use: bool,
    /// The player unit's states and attached state lists.
    pub(crate) states: &'a mut UnitStates,
    pub(crate) state_rules: &'a StateRules,
    /// Player's hireling, if present.
    pub(crate) merc: Option<&'a mut Unit>,
    /// Living Blood Golem and its potion-share percentage (`Param5`), if present.
    pub(crate) blood_golem: Option<(&'a mut Unit, i32)>,
    /// Quest bits for the current difficulty.
    pub(crate) quest_record: &'a [u16],
    pub(crate) other_scroll_bonus: u8,
    /// The world replaces the player's portal pair outside town. Returns true on success. A missing
    /// callback leaves the spell unsupported.
    pub(crate) town_portal: Option<&'a mut dyn FnMut() -> bool>,
}

impl ItemCalcContext for Drinker<'_> {
    fn seed(&mut self) -> &mut Seed {
        self.seed
    }

    /// Mode 1 (`base`) reads the base stats, mode 2 (`mod`) the modifiers over them, any other mode
    /// the full stats.
    fn stat_by_type(&mut self, stat: i32, mode: i32) -> i32 {
        match mode {
            1 => self.base_stat(stat),
            2 => self.stat(stat).wrapping_sub(self.base_stat(stat)),
            _ => self.stat(stat),
        }
    }
}

impl Drinker<'_> {
    /// Life, mana, stamina and their maxima from the vitals the use changes, other stats from the
    /// full snapshot.
    pub(crate) fn stat(&self, stat: i32) -> i32 {
        self.vital(stat).unwrap_or_else(|| Self::snapshot(&self.stats, stat))
    }

    /// Like [`Drinker::stat`], with the base snapshot outside the vitals.
    pub(crate) fn base_stat(&self, stat: i32) -> i32 {
        self.vital(stat).unwrap_or_else(|| Self::snapshot(&self.base_stats, stat))
    }

    fn vital(&self, stat: i32) -> Option<i32> {
        Some(match stat {
            unit_stat::HITPOINTS => self.vitals.hitpoints,
            unit_stat::MAXHP => self.vitals.max_life,
            unit_stat::MANA => self.vitals.mana,
            unit_stat::MAXMANA => self.vitals.max_mana,
            unit_stat::STAMINA => self.vitals.stamina,
            unit_stat::MAXSTAMINA => self.vitals.max_stamina,
            _ => return None,
        })
    }

    fn snapshot(stats: &std::collections::BTreeMap<u32, i32>, stat: i32) -> i32 {
        u32::try_from(stat).ok().and_then(|id| stats.get(&id)).copied().unwrap_or(0)
    }

    /// Record a permanent gain in both snapshots, or in the vitals for a vital maximum.
    fn add_permanent(&mut self, stat: u32, gain: i32) {
        match stat as i32 {
            unit_stat::MAXHP => self.vitals.max_life += gain,
            unit_stat::MAXMANA => self.vitals.max_mana += gain,
            unit_stat::MAXSTAMINA => self.vitals.max_stamina += gain,
            _ => {
                *self.stats.entry(stat).or_default() += gain;
                *self.base_stats.entry(stat).or_default() += gain;
            }
        }
    }
}

/// What the command did besides the inventory.
#[derive(Debug, Default)]
pub(crate) struct BeltUse {
    pub(crate) status: Option<Status>,
    /// Immediate client packets in send order.
    pub(crate) packets: Vec<Vec<u8>>,
    /// Frame for player state expiration (event 0xC).
    pub(crate) expiry: Option<u32>,
    /// Queued effect message (0xAB).
    pub(crate) staged_health: Option<u8>,
    /// Reserve the position of the player in the room update list for a state or sound.
    pub(crate) link: bool,
    /// Expiration frame for an area state list from spell 6 or 9.
    pub(crate) state_event: Option<u32>,
    /// Base stat increments from spells 3 and 8, the Book of Skill or the Potion of Life.
    pub(crate) base_stat_adds: Vec<(u32, i32)>,
    /// Carried gold and experience gained from spell 3.
    pub(crate) gold: i32,
    pub(crate) experience: u32,
    /// `(quest, state_bit, set)` updates on the player's current-difficulty quest record
    /// (`ass `, `xyz `, `tr2 `).
    pub(crate) quest_bit_changes: Vec<(usize, u32, bool)>,
    /// The caller must reset skills and stats before consuming the token.
    pub(crate) respec: bool,
    /// The spell ran on the hireling.
    pub(crate) on_merc: bool,
    /// Hireling state expiration frame.
    pub(crate) merc_state_event: Option<u32>,
    /// Replace the hireling's regeneration timer.
    pub(crate) merc_regen: Option<u32>,
    /// Mark the player's current skill action as executed.
    pub(crate) do_done: bool,
}

/// Scale life restoration by player class (`charstats.txt` `HealthPotionPercent`).
fn life_bonus(class_id: i32, value: i32) -> i32 {
    match class_id {
        0 | 3 | 6 | 7 => (value >> 1).wrapping_add(value),
        4 => value.wrapping_mul(2),
        _ => value,
    }
}

/// Scale mana restoration by player class (`charstats.txt` `ManaPotionPercent`).
fn mana_bonus(class_id: i32, value: i32) -> i32 {
    match class_id {
        1 | 2 | 5 | 7 => value.wrapping_mul(2),
        0 | 3 | 6 => (value >> 1).wrapping_add(value),
        _ => value,
    }
}

/// Clear each carried item's cursor flag and send 0x3F with icon 0xFF and skill 0xFFFF.
pub(super) fn clear_cursor_flags(items: &mut [super::generate::Item], packets: &mut Vec<Vec<u8>>) {
    for item in items.iter_mut().filter(|i| i.flags & flag::CURSOR != 0) {
        item.flags &= !flag::CURSOR;
        let mut p = vec![0x3F, 0xFF];
        p.extend_from_slice(&item.guid.to_le_bytes());
        p.extend_from_slice(&0xFFFFu16.to_le_bytes());
        packets.push(p);
    }
}

impl Loot {
    /// Use a belt item on the player or hireling (0x26).
    pub(crate) fn use_belt_item(&mut self, client: usize, drinker: &mut Drinker<'_>, guid: u32, use_merc: bool) -> BeltUse {
        let mut out = BeltUse::default();
        // Only a belt item in this inventory is valid. The target is always in range at the
        // player's own coordinates.
        let inventory = self.inventory(client);
        let Some(index) = inventory.items.iter().position(|i| i.guid == guid) else {
            out.status = Some(Status::BadTarget);
            return out;
        };
        if inventory.items[index].mode != mode::BELT {
            out.status = Some(Status::BadTarget);
            return out;
        }
        let (result, bad) = self.use_item_at_coords(client, drinker, index, use_merc, &mut out);
        out.status = Some(if result == 0 && bad { Status::BadParams } else { Status::Ok });
        out
    }

    /// Use a stored item at a location (0x20). A failed use with the bad-item flag set returns
    /// `Status::BadParams`.
    pub(crate) fn use_stored_item(&mut self, client: usize, drinker: &mut Drinker<'_>, guid: u32) -> BeltUse {
        let mut out = BeltUse::default();
        // Only a stored item in this inventory can cancel a pending spell cursor.
        let inventory = self.inventory(client);
        let Some(index) = inventory.position(guid).filter(|&i| inventory.items[i].mode == mode::CONTAINER) else {
            out.status = Some(Status::BadTarget);
            return out;
        };
        let (result, bad) = self.special_items_bonuses(client, drinker, index, &mut out);
        out.status = Some(if result == 0 && bad { Status::BadParams } else { Status::Ok });
        out
    }

    /// Return success and the bad-item flag separately.
    fn special_items_bonuses(&mut self, client: usize, drinker: &mut Drinker<'_>, index: usize, out: &mut BeltUse) -> (i32, bool) {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        clear_cursor_flags(&mut inventory.items, &mut out.packets);
        // A busy cursor blocks use.
        if inventory.items.iter().any(|i| i.mode == mode::CURSOR) {
            return (0, false);
        }
        let item = &inventory.items[index];
        let guid = item.guid;
        let class_id = item.class_id;
        if !tables.item(class_id).is_some_and(|r| r.useable()) {
            return (0, true);
        }
        // A tome needs at least one charge.
        let is_book = item.item_type == item_type::BOOK;
        if is_book && super::stack::current(item, super::generate::stat::QUANTITY) <= 0 {
            return (0, false);
        }
        if drinker.trade_blocks_use {
            return (0, false);
        }
        if self.dispatch_item_spell(client, drinker, index, out) == 0 {
            return self.use_quest_consumable(client, drinker, index, class_id, out);
        }
        if is_book {
            self.use_tome_charge(client, drinker.guid, guid, out);
            return (1, false);
        }
        let inventory = self.inventory(client);
        let Some(index) = inventory.items.iter().position(|i| i.guid == guid) else { return (1, false) };
        self.lower_cast_skill(client, drinker.guid, index, out);
        let inventory = self.inventory(client);
        clear_cursor_flags(&mut inventory.items, &mut out.packets);
        self.consume_item(client, drinker.guid, index, &mut out.packets);
        (1, false)
    }

    /// The Book of Skill grants one skill point, the Potion of Life grants 20 maximum life and the
    /// Scroll of Resistance applies the bonus across difficulties. A failed check plays sound 0x13 and
    /// keeps the item while reporting success. The Token of Absolution resets skills and stats
    /// without spending Akara's respec.
    fn use_quest_consumable(
        &mut self,
        client: usize,
        drinker: &mut Drinker<'_>,
        index: usize,
        class_id: i32,
        out: &mut BeltUse,
    ) -> (i32, bool) {
        use super::pickable::{quest, quest_state};
        let code = self.data.tables.item(class_id).map(|row| row.code_bytes());
        match code.as_ref() {
            Some(b"ass ") => {
                clear_cursor_flags(&mut self.inventory(client).items, &mut out.packets);
                if quest_state(drinker.quest_record, quest::RADAMENTS_LAIR, 5) {
                    out.quest_bit_changes.push((quest::RADAMENTS_LAIR, 5, false));
                    out.base_stat_adds.push((STAT_NEWSKILLS, 1));
                    out.packets.push(crate::egress::quests::quest_state(QUESTINT_RADAMENTS_LAIR, 2, 0, 0));
                    self.consume_item(client, drinker.guid, index, &mut out.packets);
                    return (1, false);
                }
            }
            Some(b"xyz ") => {
                clear_cursor_flags(&mut self.inventory(client).items, &mut out.packets);
                if quest_state(drinker.quest_record, quest::THE_GOLDEN_BIRD, 5) {
                    out.quest_bit_changes.push((quest::THE_GOLDEN_BIRD, 5, false));
                    out.base_stat_adds.push((unit_stat::MAXHP as u32, POTION_OF_LIFE_MAXHP));
                    out.packets.push(crate::egress::quests::quest_state(QUESTINT_THE_GOLDEN_BIRD, 2, 0, 0));
                    self.consume_item(client, drinker.guid, index, &mut out.packets);
                    return (1, false);
                }
            }
            Some(b"tr2 ") => {
                clear_cursor_flags(&mut self.inventory(client).items, &mut out.packets);
                if quest_state(drinker.quest_record, quest::PRISON_OF_ICE, 8)
                    && !quest_state(drinker.quest_record, quest::PRISON_OF_ICE, 7)
                {
                    out.quest_bit_changes.push((quest::PRISON_OF_ICE, 7, true));
                    let bonus = drinker.other_scroll_bonus + crate::quest::a5q3::RESISTANCE_PER_SCROLL;
                    let (list, updates) = super::resistance_scroll::grant(drinker.guid, bonus);
                    drinker.states.attach(list);
                    out.packets.extend(updates.map(|message| message.encode()));
                    out.packets.push(crate::egress::quests::quest_state(QUESTINT_PRISON_OF_ICE, 2, 0, 0));
                    self.consume_item(client, drinker.guid, index, &mut out.packets);
                    return (1, false);
                }
            }
            Some(b"toa ") => {
                clear_cursor_flags(&mut self.inventory(client).items, &mut out.packets);
                out.respec = true;
                return (1, false);
            }
            _ => return (0, false),
        }
        let inventory = self.inventory(client);
        inventory.set_owner_sound(SOUND_QUEST_ITEM_REFUSED);
        out.link |= !inventory.native;
        (1, false)
    }

    /// Equipment can change during the reset. Find the token again by its original GUID.
    pub(crate) fn consume_respec_token(&mut self, client: usize, player_guid: u32, guid: u32) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        if let Some(index) = self.inventory(client).position(guid) {
            self.consume_item(client, player_guid, index, &mut packets);
        }
        packets
    }

    /// Consumption keeps the last withdrawal page and the current storage cell.
    pub(super) fn consume_item(&mut self, client: usize, player_guid: u32, index: usize, packets: &mut Vec<Vec<u8>>) {
        let data = std::sync::Arc::clone(&self.data);
        let inventory = self.inventory(client);
        let mut item = inventory.items.remove(index);
        inventory.updates.retain(|&(g, _)| g != item.guid);
        item.page = item.previous_page;
        match serialize::item_unit_packet(&data.tables, &item, action::REMOVE_FROM_CONTAINER, flag::REMOVED, (UNIT_PLAYER, player_guid)) {
            Some(p) => packets.push(p),
            None => self.unported.push((item.guid, "item serialization (affix stat lists)")),
        }
        self.cancel_item_replenish(&item);
    }

    /// Send 0x9C with the removed flag, delete the item and compact its belt column.
    pub(super) fn consume_item_and_remove(&mut self, client: usize, index: usize, packets: &mut Vec<Vec<u8>>) {
        let data = std::sync::Arc::clone(&self.data);
        let inventory = self.inventory(client);
        let (guid, column) = (inventory.items[index].guid, inventory.items[index].pos.0);
        match serialize::item_packet(&data.tables, &inventory.items[index], action::REMOVE_FROM_BELT, flag::REMOVED) {
            Some(p) => packets.push(p),
            None => self.unported.push((guid, "item serialization (affix stat lists)")),
        }
        let inventory = self.inventory(client);
        let removed = inventory.items.remove(index);
        inventory.updates.retain(|&(g, _)| g != guid);
        sort_belt_column(inventory, column);
        self.cancel_item_replenish(&removed);
    }

    /// Return success and the bad-item flag separately.
    fn use_item_at_coords(
        &mut self,
        client: usize,
        drinker: &mut Drinker<'_>,
        index: usize,
        use_merc: bool,
        out: &mut BeltUse,
    ) -> (i32, bool) {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        clear_cursor_flags(&mut self.inventory(client).items, &mut out.packets);
        let inventory = self.inventory(client);
        // An item on the cursor blocks use.
        if inventory.items.iter().any(|i| i.mode == mode::CURSOR) {
            return (0, false);
        }
        let item = &inventory.items[index];
        let guid = item.guid;
        let class_id = item.class_id;
        if item.mode != mode::BELT || !tables.item(class_id).is_some_and(|r| r.useable()) {
            return (0, true);
        }
        if drinker.trade_blocks_use {
            return (0, false);
        }
        if use_merc && drinker.expansion && !tables.is_hireling_potion(class_id) {
            return (0, false);
        }
        // Use the hireling when available, otherwise the player.
        out.on_merc = use_merc && drinker.expansion && drinker.merc.is_some();
        if self.dispatch_item_spell(client, drinker, index, out) == 0 {
            return (0, false);
        }
        let inventory = self.inventory(client);
        let index = inventory.items.iter().position(|i| i.guid == guid).expect("drunk item");
        self.lower_cast_skill(client, drinker.guid, index, out);
        let inventory = self.inventory(client);
        clear_cursor_flags(&mut inventory.items, &mut out.packets);
        self.consume_item_and_remove(client, index, &mut out.packets);
        (1, false)
    }

    /// Keep the tome after a cast. Decrement its charges and send the quantity (0x3E), item (0x7C)
    /// and skill (0x22) updates in order.
    fn use_tome_charge(&mut self, client: usize, player_guid: u32, guid: u32, out: &mut BeltUse) {
        use super::generate::stat;
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        let Some(index) = inventory.items.iter().position(|i| i.guid == guid) else { return };
        // Require a valid cast skill.
        if super::stack::item_skill_id(tables, &inventory.items[index]) == -1 {
            return;
        }
        let book = &mut inventory.items[index];
        if super::stack::current(book, stat::QUANTITY) <= 0 {
            return;
        }
        book.set(stat::QUANTITY, book.stat(stat::QUANTITY).wrapping_sub(1));
        let quantity = super::stack::current(book, stat::QUANTITY);
        out.packets.push(super::stack::update_item_stats(guid, true, stat::QUANTITY, quantity as u32, 0));
        // Notify the client of the tome's use.
        let mut packet = vec![0x7C, UNIT_ITEM];
        packet.extend_from_slice(&guid.to_le_bytes());
        out.packets.push(packet);
        self.lower_cast_skill(client, player_guid, index, out);
    }

    /// Decrement the book or scroll skill quantity down to zero and send 0x22. At zero, a selected
    /// right-hand skill falls back to Attack.
    pub(super) fn lower_cast_skill(&mut self, client: usize, player_guid: u32, index: usize, out: &mut BeltUse) {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        let cast_skill = super::stack::item_skill_id(tables, &inventory.items[index]);
        if cast_skill != -1 {
            if let Some(entry) = inventory.skills.iter_mut().find(|s| s.0 == cast_skill) {
                let mut quantity = entry.1 - 1;
                if quantity <= 0 {
                    // Fall back to Attack if this was the selected right-hand skill.
                    let inventory = self.inventory(client);
                    if inventory.hands.right == (super::skill_select::Hand { skill: cast_skill, owner: super::skill_select::OWN }) {
                        let mut unported = Vec::new();
                        inventory.server_select_skill(&data.skill_rules, player_guid, false, super::skill_select::SKILL_ATTACK, super::skill_select::OWN, &mut out.packets, &mut unported);
                        self.unported.extend(unported);
                    }
                    quantity = 0;
                }
                let inventory = self.inventory(client);
                if let Some(entry) = inventory.skills.iter_mut().find(|s| s.0 == cast_skill) {
                    entry.1 = quantity;
                }
                out.packets.push(super::stack::update_item_skill(UNIT_PLAYER, player_guid, cast_skill, quantity as u8));
            }
        }
    }

    /// Books and scrolls select their spell by suffix. Other items use the base row. Initialize a
    /// spell before setting the cursor flag and apply it with the flag set.
    pub(super) fn dispatch_item_spell(&mut self, client: usize, drinker: &mut Drinker<'_>, index: usize, out: &mut BeltUse) -> i32 {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let item = &self.inventory(client).items[index];
        let guid = item.guid;
        let Some((spell, skill, icon)) = item_spell(tables, item) else { return 0 };
        let Some(row) = tables.item(item.class_id) else { return 0 };
        let has_cursor = self.inventory(client).items[index].flags & flag::CURSOR != 0;
        if spell == spell::IDENTIFY && !has_cursor {
            // Show the spell icon and skill with 0x3F. Keep the item until a target is selected.
            self.inventory(client).items[index].flags |= flag::CURSOR;
            if let Some(icon) = icon {
                out.packets.push(set_spell_icon(guid, icon, skill as u16));
            }
            return 0;
        }
        self.inventory(client).items[index].flags |= flag::CURSOR;
        let frame = drinker.frame;
        let applied = if out.on_merc {
            // Only healing, thawing and antidote potions can target the hireling.
            let groups = &data.state_groups;
            let rules = drinker.state_rules;
            let unit = drinker.merc.as_deref_mut().expect("hireling");
            let mut merc = Merc { unit };
            match spell {
                SPELL_CONSUMABLE => consumable_on_monster(&data, row, &mut merc, frame, rules, false, out),
                spell::SIMPLE => consumable_on_monster(&data, row, &mut merc, frame, rules, true, out),
                spell::PERCENT_RESTORATION => percent_restoration_on_monster(&data, row, &mut merc),
                spell::REFRESH_BUFF_STATES => {
                    let mut event = None;
                    let applied = refresh_buff_states(&data, groups, rules, row, &mut merc, frame, &mut event);
                    out.merc_state_event = event.or(out.merc_state_event);
                    Ok(applied)
                }
                spell::TIMED_BUFF_STATS => {
                    let mut event = None;
                    let applied = apply_timed_buff_stats(&data, groups, rules, row, &mut merc, frame, &mut event);
                    out.merc_state_event = event.or(out.merc_state_event);
                    Ok(applied)
                }
                _ => Err("item spell on the hireling other than the potion spells"),
            }
        } else {
            match spell {
                // The scroll targets itself and is already identified, so the spell fails.
                spell::IDENTIFY => Ok(self.inventory(client).items[index].flags & flag::IDENTIFIED == 0),
                spell::TOWN_PORTAL => town_portal_scroll(drinker, self.inventory(client), guid, out),
                SPELL_CONSUMABLE | spell::SIMPLE => {
                    let state = i32::from(row.state());
                    if state == i32::from(STATE_HEALTHPOT) || state == i32::from(STATE_MANAPOT) || state <= 0 {
                        apply_consumable_effects(&data, row, drinker, spell == spell::SIMPLE, out)
                    } else {
                        Err("ItemApplyConsumableEffects state list other than healthpot/manapot")
                    }
                }
                spell::PERCENT_RESTORATION => apply_percent_restoration(&data, row, drinker, out),
                spell::REFRESH_BUFF_STATES | spell::TIMED_BUFF_STATS => {
                    let mut event = None;
                    let states_before = drinker.states.has_changes();
                    let applied = {
                        let rules = drinker.state_rules;
                        let mut player = PlayerTarget { drinker: &mut *drinker };
                        if spell == spell::TIMED_BUFF_STATS {
                            apply_timed_buff_stats(&data, &data.state_groups, rules, row, &mut player, frame, &mut event)
                        } else {
                            refresh_buff_states(&data, &data.state_groups, rules, row, &mut player, frame, &mut event)
                        }
                    };
                    out.state_event = event.or(out.state_event);
                    // Queue the player for a state update.
                    out.link |= drinker.states.has_changes() && !states_before;
                    Ok(applied)
                }
                spell::OPEN_CUBE => Ok(self.open_cube(client, drinker.guid, guid, out)),
                spell::ADD_ITEM_VALUE_TO_STAT => {
                    let item = &self.inventory(client).items[index];
                    Ok(add_item_value_to_stat(tables, item, out))
                }
                spell::FIREBALL => Err("ItemCastFireballOnTarget"),
                _ => Err("ItemSkillCastExplosivePotionSkill"),
            }
        };
        let applied = applied.unwrap_or_else(|step| {
            self.unported.push((guid, step));
            false
        });
        if !applied && out.on_merc {
            // A hireling has no client and clears only its own inventory. Skip 0x7C and leave the
            // player's cursor flag until the next use.
            return 0;
        }
        if !applied {
            let inventory = self.inventory(client);
            clear_cursor_flags(&mut inventory.items, &mut out.packets);
            // Notify the client which unit used the item.
            let mut p = vec![0x7C, UNIT_ITEM];
            p.extend_from_slice(&guid.to_le_bytes());
            out.packets.push(p);
            return 0;
        }
        1
    }

    /// Opening the cube sets the interaction target and sends 0x77 0x15 before rebuilding book and
    /// scroll quantities (0x22). Keep the cube, clear the cursor and send 0x7C.
    fn open_cube(&mut self, client: usize, player_guid: u32, cube: u32, out: &mut BeltUse) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let mut unported = Vec::new();
        let inventory = self.inventory(client);
        inventory.interact = Some((UNIT_ITEM, cube));
        out.packets.push(vec![0x77, 0x15]);
        let before = inventory.direct.len();
        inventory.rebuild_book_scroll_skill_quantities(&data.tables, &data.skill_rules, player_guid, &mut unported);
        out.packets.extend(inventory.direct.drain(before..));
        self.unported.extend(unported);
        false
    }
}

/// Add the item's nonzero value to the player's base stat selected by the item's file index.
fn add_item_value_to_stat(tables: &super::tables::ItemTables, item: &super::generate::Item, out: &mut BeltUse) -> bool {
    let stat = item.file_index;
    if stat < 0 || stat >= tables.stat_save.len() as i32 {
        return false;
    }
    let value = item.stat(VALUE).wrapping_add(super::affix::mod_total(item, VALUE));
    if value == 0 {
        return false;
    }
    out.base_stat_adds.push((stat as u32, value));
    true
}

/// The unit a buff spell (6, 9) acts on.
trait BuffUnit: ItemCalcContext {
    fn owner(&self) -> (u32, u32);
    fn states(&mut self) -> &mut UnitStates;
    /// Read current stat values for buff formulas.
    fn current_stat(&self, stat: u32) -> i32;
    /// Set a base stat.
    fn set_unit_stat(&mut self, stat: u32, value: i32);
}

/// The drinking player as a [`BuffUnit`].
struct PlayerTarget<'d, 'a> {
    drinker: &'d mut Drinker<'a>,
}

impl ItemCalcContext for PlayerTarget<'_, '_> {
    fn seed(&mut self) -> &mut Seed {
        self.drinker.seed
    }
    fn stat_by_type(&mut self, stat: i32, mode: i32) -> i32 {
        self.drinker.stat_by_type(stat, mode)
    }
}

impl BuffUnit for PlayerTarget<'_, '_> {
    fn owner(&self) -> (u32, u32) {
        (u32::from(UNIT_PLAYER), self.drinker.guid)
    }
    fn states(&mut self) -> &mut UnitStates {
        self.drinker.states
    }
    fn current_stat(&self, stat: u32) -> i32 {
        match stat {
            STAMINA => self.drinker.vitals.stamina,
            MAXSTAMINA => self.drinker.vitals.max_stamina,
            _ => 0,
        }
    }
    fn set_unit_stat(&mut self, stat: u32, value: i32) {
        if stat == STAMINA {
            self.drinker.vitals.stamina = value;
        }
    }
}

/// Hireling targeted by a potion.
struct Merc<'u> {
    unit: &'u mut Unit,
}

impl ItemCalcContext for Merc<'_> {
    fn seed(&mut self) -> &mut Seed {
        &mut self.unit.seed
    }
    fn stat_by_type(&mut self, stat: i32, _mode: i32) -> i32 {
        self.unit.stat(stat as u32)
    }
}

impl BuffUnit for Merc<'_> {
    fn owner(&self) -> (u32, u32) {
        (UNIT_MONSTER, self.unit.guid)
    }
    fn states(&mut self) -> &mut UnitStates {
        &mut self.unit.states
    }
    fn current_stat(&self, stat: u32) -> i32 {
        self.unit.stat(stat)
    }
    fn set_unit_stat(&mut self, stat: u32, value: i32) {
        let base = self.unit.base_stats().get(&stat).copied().unwrap_or(0);
        let full = self.unit.stat(stat);
        self.unit.set(stat, base.wrapping_add(value.wrapping_sub(full)));
    }
}

/// Remove the state's list, recalculate stats and clear the state.
fn remove_state_list(states: &mut UnitStates, rules: &StateRules, state: u32) {
    if let Some(index) = states.by_state(state) {
        states.lists.remove(index);
        states.set(rules, state, false);
    }
}

/// Clear other states and lists in the same nonzero group. Removal mode also clears the requested
/// state.
pub(super) fn update_state(groups: &[i16], rules: &StateRules, states: &mut UnitStates, state: u32, remove_only: bool) -> bool {
    let Some(&group) = groups.get(state as usize) else { return false };
    if group == 0 {
        return false;
    }
    let mut removed = false;
    for (other, &g) in groups.iter().enumerate() {
        let other = other as u32;
        if (other != state || remove_only) && g == group && states.get(other) {
            removed = true;
            states.set(rules, other, false);
            if let Some(index) = states.by_state(other) {
                states.lists.remove(index);
            }
        }
    }
    removed
}

/// Apply three stat formulas to a timed state list and record its expiration frame for event 0xC.
fn apply_timed_buff_stats(
    data: &super::ground::LootData,
    groups: &[i16],
    rules: &StateRules,
    row: &super::tables::ItemRow,
    unit: &mut dyn BuffUnit,
    frame: u32,
    event: &mut Option<u32>,
) -> bool {
    let state = i32::from(row.state());
    if state <= 0 || state >= data.states_count {
        return false;
    }
    let duration = calc::evaluate_item_formula(&data.items_code, row.spell_len(), unit);
    if duration <= 0 {
        return false;
    }
    let state = state as u32;
    update_state(groups, rules, unit.states(), state, false);
    let frame = frame as i32;
    let existing = unit.states().by_state(state);
    let previous = existing.map_or(0, |i| unit.states().lists[i].timeout.wrapping_sub(frame));
    let expire = frame.wrapping_add(previous).wrapping_add(duration);
    let index = match existing {
        Some(index) => index,
        None => {
            // Attach a timed list owned by the unit and activate its state.
            let (owner_type, owner_guid) = unit.owner();
            let mut list = StatList::new(2, 0, owner_type, owner_guid);
            list.state = state;
            unit.states().set(rules, state, true);
            unit.states().attach(list);
            unit.states().lists.len() - 1
        }
    };
    if expire != 0 {
        unit.states().lists[index].set_timeout(expire);
        *event = Some(expire as u32);
    }
    let stat_count = data.tables.stat_save.len() as i32;
    for i in 0..3 {
        let stat = i32::from(row.spell_stat(i));
        if stat < 0 || stat >= stat_count {
            continue;
        }
        let value = calc::evaluate_item_formula(&data.items_code, row.spell_calc(i), unit);
        if value == 0 {
            continue;
        }
        // Replace the value on the list.
        unit.states().lists[index].set_stat(stat as u32, value, 0);
        if stat as u32 == STAMINARECOVERYBONUS && value > 0 {
            let max = unit.current_stat(MAXSTAMINA);
            if unit.current_stat(STAMINA) < max {
                unit.set_unit_stat(STAMINA, max.wrapping_add(0x100));
            }
        }
    }
    true
}

/// Clear both configured states and their lists before applying the timed buff.
fn refresh_buff_states(
    data: &super::ground::LootData,
    groups: &[i16],
    rules: &StateRules,
    row: &super::tables::ItemRow,
    unit: &mut dyn BuffUnit,
    frame: u32,
    event: &mut Option<u32>,
) -> bool {
    let mut applied = false;
    for i in 0..2 {
        let state = i32::from(row.cstate(i));
        if state > 0 && state < data.states_count {
            let state = state as u32;
            remove_state_list(unit.states(), rules, state);
            if unit.states().get(state) {
                unit.states().set(rules, state, false);
            }
            applied = true;
        }
    }
    apply_timed_buff_stats(data, groups, rules, row, unit, frame, event) || applied
}

/// Hirelings receive double life restoration and unchanged mana restoration. Timed effects attach
/// to the monster and restart regeneration on the next frame.
fn consumable_on_monster(
    data: &super::ground::LootData,
    row: &super::tables::ItemRow,
    merc: &mut Merc<'_>,
    frame: u32,
    rules: &StateRules,
    simple: bool,
    out: &mut BeltUse,
) -> Result<bool, &'static str> {
    let tables = &data.tables;
    let stat_count = tables.stat_save.len() as i32;
    let now = frame as i32;
    let len = calc::evaluate_item_formula(&data.items_code, row.spell_len(), merc);
    let state = i32::from(row.state());
    let mut remaining = 0;
    let mut list = None;
    if len > 0 {
        if state <= 0 || state >= data.states_count {
            return Ok(false);
        }
        list = merc.unit.states.by_state(state as u32);
        if let Some(index) = list {
            remaining = merc.unit.states.lists[index].timeout.wrapping_sub(now);
        }
    }
    let mut applied = false;
    for i in 0..3 {
        let stat = i32::from(row.spell_stat(i));
        if stat < 0 || stat >= stat_count {
            break;
        }
        let cost = &tables.stat_save[stat as usize];
        let mut value = calc::evaluate_item_formula(&data.items_code, row.spell_calc(i), merc);
        let attrib = match stat {
            unit_stat::HPREGEN | unit_stat::HITPOINTS => {
                if stat == unit_stat::HPREGEN {
                    value = value.wrapping_shl(8);
                }
                if !simple {
                    value = value.wrapping_mul(2);
                }
                Some(unit_stat::VITALITY)
            }
            unit_stat::MANARECOVERY | unit_stat::MANA => {
                if stat == unit_stat::MANARECOVERY {
                    value = value.wrapping_shl(8);
                }
                Some(unit_stat::ENERGY)
            }
            _ => None,
        };
        if let (Some(attrib), false) = (attrib, simple) {
            let attrib = merc.unit.stat(attrib as u32);
            if attrib > 0 {
                let attrib = merc.unit.seed.draw_below(attrib);
                let roll = merc.unit.seed.draw_below(100);
                if (roll as i32) < ((attrib >> 1) as i32) {
                    value = value.wrapping_mul(2);
                }
            }
        }
        let mut scaled = value.wrapping_shl(u32::from(cost.val_shift));
        if scaled <= 0 {
            continue;
        }
        if len <= 0 {
            let current = merc.unit.stat(stat as u32);
            if i32::from(cost.max_stat) < stat_count {
                let cap = merc.unit.stat(u32::from(cost.max_stat));
                if current.wrapping_add(scaled) > cap {
                    scaled = cap.wrapping_sub(current);
                }
            }
            // Add to the base stat.
            let base = merc.unit.base_stats().get(&(stat as u32)).copied().unwrap_or(0);
            merc.unit.set(stat as u32, base.wrapping_add(scaled));
        } else {
            let delay = now.wrapping_add(remaining).wrapping_add(len);
            let index = match list {
                Some(index) => index,
                None => {
                    let mut new = StatList::new(2, delay, UNIT_MONSTER, merc.unit.guid);
                    new.state = state as u32;
                    merc.unit.states.set(rules, state as u32, true);
                    out.merc_regen = Some(frame.wrapping_add(1));
                    merc.unit.states.attach(new);
                    let index = merc.unit.states.lists.len() - 1;
                    list = Some(index);
                    index
                }
            };
            let l = &mut merc.unit.states.lists[index];
            l.set_timeout(delay);
            let key = (stat as u32) << 16;
            let current = l.stats.binary_search_by_key(&key, |(k, _)| *k).map_or(0, |at| l.stats[at].1);
            if i == 0 {
                out.merc_state_event = Some(delay as u32);
            }
            let total = len.wrapping_add(remaining);
            if total > 0 {
                l.set_stat(stat as u32, current.wrapping_mul(remaining).wrapping_add(scaled) / total, 0);
            }
        }
        applied = true;
    }
    Ok(applied)
}

/// Apply instant percentage restoration to the hireling.
fn percent_restoration_on_monster(data: &super::ground::LootData, row: &super::tables::ItemRow, merc: &mut Merc<'_>) -> Result<bool, &'static str> {
    let tables = &data.tables;
    let stat_count = tables.stat_save.len() as i32;
    let len = calc::evaluate_item_formula(&data.items_code, row.spell_len(), merc);
    if len > 0 {
        let state = i32::from(row.state());
        if state <= 0 || state >= data.states_count {
            return Ok(false);
        }
        return Err("ItemApplyPercentRestoration timed state list");
    }
    let mut applied = false;
    for i in 0..3 {
        let stat = i32::from(row.spell_stat(i));
        if stat < 0 || stat >= stat_count || i32::from(tables.stat_save[stat as usize].max_stat) >= stat_count {
            continue;
        }
        let percent = calc::evaluate_item_formula(&data.items_code, row.spell_calc(i), merc);
        if percent <= 0 {
            continue;
        }
        let max = merc.unit.stat(u32::from(tables.stat_save[stat as usize].max_stat));
        let mut gain = if percent == 100 { max } else { super::affix::apply_percent(max, percent, 100) };
        let current = merc.unit.stat(stat as u32);
        if current.wrapping_add(gain) > max {
            gain = max.wrapping_sub(current);
        }
        let base = merc.unit.base_stats().get(&(stat as u32)).copied().unwrap_or(0);
        merc.unit.set(stat as u32, base.wrapping_add(gain));
        applied = true;
    }
    Ok(applied)
}

/// Unit events scheduled by the area for item use commands 0x26, 0x20 and 0x27.
pub(crate) struct AreaUse {
    pub(crate) status: Option<Status>,
    pub(crate) player: crate::monster::ai::UnitId,
    pub(crate) merc: Option<crate::monster::ai::UnitId>,
    pub(crate) state_event: Option<u32>,
    pub(crate) merc_state_event: Option<u32>,
    pub(crate) merc_regen: Option<u32>,
    /// Consuming a Token of Absolution resets skills and stats and plays sound 2.
    pub(crate) respec: bool,
    /// Experience the area awards the player, with any level-up.
    pub(crate) experience: u32,
}

/// Use a belt item in the area. Queue immediate replies, schedule potion expiration and return area
/// events in [`AreaUse`]. Returns `None` without loot.
pub(crate) fn use_belt_in_area(
    st: &mut crate::monster::live::State,
    game: &mut Game,
    client: usize,
    guid: u32,
    use_merc: bool,
    in_town: bool,
    town_portal: Option<&mut dyn FnMut(&mut crate::path::CollisionMap) -> bool>,
) -> Option<AreaUse> {
    use_in_area_with(st, game, client, in_town, town_portal, |loot, drinker| loot.use_belt_item(client, drinker, guid, use_merc))
}

/// Use a stored item in the area with the current town and portal context.
pub(crate) fn use_stored_in_area(
    st: &mut crate::monster::live::State,
    game: &mut Game,
    client: usize,
    guid: u32,
    in_town: bool,
    town_portal: Option<&mut dyn FnMut(&mut crate::path::CollisionMap) -> bool>,
) -> Option<AreaUse> {
    use_in_area_with(st, game, client, in_town, town_portal, |loot, drinker| loot.use_stored_item(client, drinker, guid))
}

/// Use an item on another item in the area. Only identify reads the target item. Other spells act
/// on the player.
pub(crate) fn use_on_item_in_area(
    st: &mut crate::monster::live::State,
    game: &mut Game,
    client: usize,
    packet: &[u8],
    in_town: bool,
    town_portal: Option<&mut dyn FnMut(&mut crate::path::CollisionMap) -> bool>,
) -> Option<AreaUse> {
    use_in_area_with(st, game, client, in_town, town_portal, |loot, drinker| loot.use_item_on_item(client, drinker, packet))
}

fn use_in_area_with(
    st: &mut crate::monster::live::State,
    game: &mut Game,
    client: usize,
    in_town: bool,
    town_portal: Option<&mut dyn FnMut(&mut crate::path::CollisionMap) -> bool>,
    run: impl FnOnce(&mut Loot, &mut Drinker<'_>) -> BeltUse,
) -> Option<AreaUse> {
    use crate::egress::frame::{PlayerTimer, link_unit, set_event};
    let quest_record: Vec<u16> = st
        .quests
        .as_deref()
        .and_then(|q| q.player_by_client(client).map(|p| q.players[p].record.to_vec()))
        .unwrap_or_else(|| game.clients[client].quest_record.clone());
    let index = st.units.iter().position(|u| u.client == Some(client))?;
    let owner_id = st.units[index].id;
    // Resolve a living Blood Golem and its potion-share parameter before taking mutable borrows.
    let golem_guid = st
        .combat
        .summon
        .pets
        .get(&owner_id)
        .and_then(|lists| lists.get(crate::monster::live::combat::merc_load::PETTYPE_GOLEM))
        .and_then(|list| list.pets.first().copied());
    let golem_index = golem_guid.and_then(|g| {
        st.units.iter().position(|u| {
            u.kind == UNIT_MONSTER
                && u.guid == g
                && u.class_id == BLOOD_GOLEM
                && !st.combat.summon.freed.contains(&u.id)
                && !crate::monster::live::combat::summon::check_for_mode_zero_death(st, u.id)
        })
    });
    let blood_golem_param5 = golem_index.and_then(|idx| {
        let id = st.units[idx].id;
        let skill = st.class_rules(id).class.skills.first().copied().filter(|&s| s >= 0)?;
        let row = st.combat.rules.as_ref()?.skills.get(usize::try_from(skill).ok()?)?;
        Some(row.param[5])
    });
    let loot = st.loot.as_mut()?;
    // Only a living hireling can receive a potion.
    let hireling = st
        .combat
        .summon
        .pets
        .get(&owner_id)
        .and_then(|lists| lists.get(crate::monster::live::combat::merc_load::PETTYPE_HIREABLE))
        .and_then(|list| list.pets.first().copied())
        .or_else(|| loot.inventory(client).hireling);
    let merc_index = hireling.and_then(|g| {
        st.units.iter().position(|u| {
            u.kind == UNIT_MONSTER
                && u.guid == g
                && !st.combat.summon.freed.contains(&u.id)
                && !st.combat.summon.merc_dying.contains(&u.id)
        })
    });
    // Resolve the legacy trade partner at use time, including casts started before the request.
    let trade_blocks_use = !st.rules.native_d2r
        && matches!(loot.inventory(client).interact, Some((UNIT_PLAYER, guid))
            if st.units.iter().any(|u| u.kind == u32::from(UNIT_PLAYER) && u.guid == guid && u.client.is_some()));
    let (player, merc, golem) = triple_mut(&mut st.units, index, merc_index, golem_index);
    let blood_golem = golem.zip(blood_golem_param5);
    let unit = player.id;
    let merc_id = merc.as_ref().map(|m| m.id);
    let merc_states_pending = merc.as_ref().is_some_and(|m| m.states.has_changes());
    let stat_count = loot.data.tables.stat_save.len() as u32;
    let mut stats: std::collections::BTreeMap<u32, i32> =
        (0..stat_count).map(|id| (id, player.stat(id))).filter(|&(_, value)| value != 0).collect();
    let mut base_stats: std::collections::BTreeMap<u32, i32> =
        player.base_stats().range(..stat_count).map(|(&id, &value)| (id, value)).collect();
    // Carried gold lives in the inventory.
    let gold = loot.inventory(client).gold;
    stats.insert(GOLD, gold);
    base_stats.insert(GOLD, gold);
    let experience_cap = st.rules.experience.max_experience(player.class);
    let frame = game.frame;
    let target = &mut game.clients[client];
    let vitals = target.unit.as_mut()?;
    let stamina = vitals.stamina;
    let mut drinker = Drinker {
        guid: player.guid,
        class_id: player.class_id,
        stats,
        base_stats,
        experience_cap,
        expansion: st.rules.expansion,
        seed: &mut player.seed,
        vitals,
        frame,
        in_town,
        trade_blocks_use,
        states: &mut player.states,
        state_rules: &st.rules.states,
        merc,
        blood_golem,
        quest_record: &quest_record,
        other_scroll_bonus: target.other_scroll_bonus,
        town_portal: None,
    };
    let map = &mut st.map;
    let mut spawn = town_portal.map(|cast| move || cast(map));
    drinker.town_portal = spawn.as_mut().map(|spawn| spawn as &mut dyn FnMut() -> bool);
    let outcome = run(loot, &mut drinker);
    drop(drinker);
    if outcome.do_done {
        st.combat.do_done.insert(unit);
    }
    for (_, what) in loot.unported.drain(..) {
        st.events.push(crate::monster::live::Event::Unported { frame, unit, what });
    }
    for packet in &outcome.packets {
        target.queue_packet(packet);
    }
    if let Some(hp_pct128) = outcome.staged_health {
        target.staged_health.push(crate::egress::vitals::StagedHealth { hp_pct128 });
    }
    if let Some(at) = outcome.expiry {
        set_event(game, client, PlayerTimer::StatListExpiry, at);
    }
    // A new hireling state takes its room position during use, before later commands.
    // Extending an existing list leaves the first link alone.
    if outcome.on_merc
        && !merc_states_pending
        && let Some(id) = merc_id
        && st.units[id as usize].states.has_changes()
    {
        st.link_monster_for_update(game, id);
    }
    if outcome.link {
        link_unit(game, client);
    }
    for &(quest, bit, set) in &outcome.quest_bit_changes {
        if let Some(quests) = st.quests.as_deref_mut()
            && let Some(p) = quests.player_by_client(client)
        {
            if set {
                quests.qset(p, quest as u8, bit as u8);
            } else {
                quests.qunset(p, quest as u8, bit as u8);
            }
        }
        let rec = &mut game.clients[client].quest_record;
        if rec.len() <= quest {
            rec.resize(quest + 1, 0);
        }
        if set {
            rec[quest] |= 1u16 << bit;
        } else {
            rec[quest] &= !(1u16 << bit);
        }
    }
    if outcome.gold != 0
        && let Some(loot) = st.loot.as_mut()
    {
        let inventory = loot.inventory(client);
        inventory.gold = inventory.gold.wrapping_add(outcome.gold);
    }
    let player = &mut st.units[index];
    let client_rec = &mut game.clients[client];
    let vitals = client_rec.unit.as_mut()?;
    if vitals.stamina != stamina {
        // Mirror base stamina in the outgoing player stats.
        player.set(STAMINA, vitals.stamina);
    }
    let stat_save = &st.loot.as_ref().expect("loot").data.tables.stat_save;
    for &(stat, value) in &outcome.base_stat_adds {
        // Send base values for stats with callback bit 12, except life, mana, stamina and
        // experience.
        if stat == unit_stat::MAXHP as u32 {
            let old_max = player.stat(unit_stat::MAXHP as u32);
            let hp = player.stat(unit_stat::HITPOINTS as u32);
            let base_max = player.base_stats().get(&stat).copied().unwrap_or(0).wrapping_add(value);
            player.set(stat, base_max);
            let new_max = player.stat(unit_stat::MAXHP as u32);
            // Rescale current life proportionally when maximum life changes.
            if new_max != old_max && old_max > 0 && hp > 0 {
                let old_eff = old_max.max(0x100);
                let scaled = ((new_max as f32 / old_eff as f32) * hp as f32) as i32;
                let new_hp = scaled.clamp(1, new_max);
                let hp_bonus = hp.wrapping_sub(player.base_stats().get(&(unit_stat::HITPOINTS as u32)).copied().unwrap_or(0));
                player.set(unit_stat::HITPOINTS as u32, new_hp.wrapping_sub(hp_bonus));
                vitals.hitpoints = new_hp;
            }
            vitals.max_life = new_max;
            client_rec.changed_stats.push((stat as u16, new_max as u32));
            continue;
        }
        let total = player.base_stats().get(&stat).copied().unwrap_or(0).wrapping_add(value);
        player.set(stat, total);
        match stat as i32 {
            unit_stat::MAXMANA => vitals.max_mana = player.stat(stat),
            unit_stat::MAXSTAMINA => vitals.max_stamina = player.stat(stat),
            _ => {}
        }
        // Attribute messages carry stat IDs up to LAST_SENT_STAT only.
        let flags = stat_save.get(stat as usize).map_or(0, |c| c.flags);
        if flags & (1 << 12) != 0 && !matches!(stat, 6 | 8 | 10 | 13 | 14) && stat <= LAST_SENT_STAT {
            client_rec.changed_stats.push((stat as u16, total as u32));
        }
    }
    if outcome.packets.iter().any(|p| p.first() == Some(&0x23)) && super::skill_select::apply_selection(st, client) {
        if let Some(vitals) = game.clients[client].unit.as_mut() {
            vitals.no_mana_regen = false;
        }
    }
    sync_buff_vitals(st, game);
    Some(AreaUse {
        status: outcome.status,
        player: unit,
        merc: merc_id,
        state_event: outcome.state_event,
        merc_state_event: outcome.merc_state_event,
        merc_regen: outcome.merc_regen,
        respec: outcome.respec,
        experience: outcome.experience,
    })
}

/// `(&mut units[a], units[b], units[c])` for distinct indices.
fn triple_mut(units: &mut [Unit], a: usize, b: Option<usize>, c: Option<usize>) -> (&mut Unit, Option<&mut Unit>, Option<&mut Unit>) {
    let b = b.filter(|&i| i != a);
    let c = c.filter(|&i| i != a && Some(i) != b);
    let mut slots: [(usize, u8); 3] = [(a, 0), (b.unwrap_or(usize::MAX), 1), (c.unwrap_or(usize::MAX), 2)];
    let count = 1 + usize::from(b.is_some()) + usize::from(c.is_some());
    slots[..count].sort_unstable_by_key(|&(idx, _)| idx);
    let mut rest = units;
    let mut offset = 0usize;
    let (mut ua, mut ub, mut uc) = (None, None, None);
    for &(idx, which) in &slots[..count] {
        let (_, tail) = rest.split_at_mut(idx - offset);
        let (head, next) = tail.split_first_mut().expect("valid unit index");
        match which {
            0 => ua = Some(head),
            1 => ub = Some(head),
            _ => uc = Some(head),
        }
        offset = idx + 1;
        rest = next;
    }
    (ua.expect("player unit"), ub, uc)
}

/// Heal a unit up to its maximum life and return the actual amount added.
fn add_unit_hitpoints(unit: &mut Unit, amount: i32) -> i32 {
    if amount <= 0 {
        return 0;
    }
    let mut cur = unit.stat(unit_stat::HITPOINTS as u32);
    let max = unit.stat(unit_stat::MAXHP as u32);
    let mut added = amount;
    cur = cur.wrapping_add(amount);
    if cur > max {
        added = added.wrapping_add(max.wrapping_sub(cur));
        cur = max;
    }
    unit.set(unit_stat::HITPOINTS as u32, cur);
    added
}

/// Divert `Param5` percent of a player's life or life-regeneration restoration to a living Blood
/// Golem and subtract the actual amount healed on the golem from the player's share.
fn blood_golem_life_leech(blood_golem: &mut Option<(&mut Unit, i32)>, heal_amount: i32) -> i32 {
    let Some((golem, param5)) = blood_golem.as_mut() else {
        return heal_amount;
    };
    if heal_amount != 0 {
        let share = (*param5).wrapping_mul(heal_amount) / 100;
        heal_amount.wrapping_sub(add_unit_hitpoints(golem, share))
    } else {
        let max_hp = golem.stat(unit_stat::MAXHP as u32);
        golem.set(unit_stat::HITPOINTS as u32, max_hp);
        heal_amount
    }
}

/// Apply only the change in state-based stamina recovery so base and equipment bonuses survive.
pub(crate) fn sync_buff_vitals(st: &mut crate::monster::live::State, game: &mut Game) {
    let Some(loot) = st.loot.as_mut() else { return };
    for unit in &st.units {
        let Some(client) = unit.client else { continue };
        let bonus = unit.states.stat(STAMINARECOVERYBONUS);
        let Some(inventory) = loot.inventories.iter_mut().find(|i| i.client == client) else { continue };
        let delta = bonus.wrapping_sub(inventory.buff_stamina_bonus);
        if delta == 0 {
            continue;
        }
        if let Some(vitals) = game.clients.get_mut(client).and_then(|c| c.unit.as_mut()) {
            inventory.buff_stamina_bonus = bonus;
            vitals.staminarecoverybonus = vitals.staminarecoverybonus.wrapping_add(delta);
        }
    }
}

/// Spell icon message with the item ID and a 16-bit skill ID.
pub(super) fn set_spell_icon(guid: u32, icon: u8, skill: u16) -> Vec<u8> {
    let mut p = vec![0x3F, icon];
    p.extend_from_slice(&guid.to_le_bytes());
    p.extend_from_slice(&skill.to_le_bytes());
    p
}

/// Town and Uber Tristram block portals with sound 0x18. Elsewhere the world handles the cast.
fn town_portal_scroll(drinker: &mut Drinker<'_>, inventory: &mut super::pickup::Inventory, item: u32, out: &mut BeltUse) -> Result<bool, &'static str> {
    out.do_done = true;
    if drinker.in_town {
        // The first sound links the player even if a later command replaces it.
        inventory.set_owner_sound(SOUND_TOWN_PORTAL_FAILED);
        out.link |= !inventory.native;
        return Ok(false);
    }
    let Some(spawn) = drinker.town_portal.as_mut() else {
        return Err("ItemSkillTownPortalScrollSpell portal pair (ServerSpawnPortal)");
    };
    // The world replaces the portal pair and manages its sound, ownership and timers.
    let spawned = spawn();
    // Send the scroll's use notification.
    let mut packet = vec![0x7C, UNIT_ITEM];
    packet.extend_from_slice(&item.to_le_bytes());
    out.packets.push(packet);
    Ok(spawned)
}

/// Rejuvenation restores a percentage of each stat's maximum. Reject unsupported effects before
/// changing any stat.
fn apply_percent_restoration(
    data: &super::ground::LootData,
    row: &super::tables::ItemRow,
    drinker: &mut Drinker<'_>,
    out: &mut BeltUse,
) -> Result<bool, &'static str> {
    let tables = &data.tables;
    let stat_count = tables.stat_save.len() as i32;
    let len = calc::evaluate_item_formula(&data.items_code, row.spell_len(), drinker);
    if len > 0 {
        let state = i32::from(row.state());
        if state <= 0 || state >= data.states_count {
            return Ok(false);
        }
        return Err("ItemApplyPercentRestoration timed state list");
    }
    // Validate all slots before changing the player.
    let mut gains = Vec::new();
    for i in 0..3 {
        let stat = i32::from(row.spell_stat(i));
        if stat < 0 || stat >= stat_count || i32::from(tables.stat_save[stat as usize].max_stat) >= stat_count {
            continue;
        }
        let percent = calc::evaluate_item_formula(&data.items_code, row.spell_calc(i), drinker);
        if percent <= 0 {
            continue;
        }
        let max = match stat {
            unit_stat::HITPOINTS => drinker.vitals.max_life,
            unit_stat::MANA => drinker.vitals.max_mana,
            _ => return Err("ItemApplyPercentRestoration stat other than life/mana"),
        };
        let gain = if percent == 100 { max } else { super::affix::apply_percent(max, percent, 100) };
        gains.push((stat, max, gain));
    }
    let mut hp_modified = false;
    for &(stat, max, mut gain) in &gains {
        match stat {
            unit_stat::HITPOINTS => {
                hp_modified = true;
                gain = blood_golem_life_leech(&mut drinker.blood_golem, gain);
            }
            unit_stat::HPREGEN => {
                gain = blood_golem_life_leech(&mut drinker.blood_golem, gain);
            }
            _ => {}
        }
        let current = if stat == unit_stat::HITPOINTS { drinker.vitals.hitpoints } else { drinker.vitals.mana };
        let gain = if current.wrapping_add(gain) > max { max.wrapping_sub(current) } else { gain };
        if stat == unit_stat::HITPOINTS {
            drinker.vitals.hitpoints = current.wrapping_add(gain);
        } else {
            drinker.vitals.mana = current.wrapping_add(gain);
        }
    }
    if hp_modified {
        // Queue 0xAB without the usual four-step threshold.
        let pct = vitals::hp_percent128(drinker.vitals);
        out.staged_health = Some(pct);
        drinker.vitals.last_sent_hp_pct = pct;
    }
    Ok(!gains.is_empty())
}

/// Compact one column from the bottom up. Each new placement moves the item to the
/// end of the carried list, which also determines save and rejoin order.
pub(crate) fn sort_belt_column(inventory: &mut super::pickup::Inventory, column: i32) {
    let start = column & 3;
    let mut dest = start;
    for row in 0..4 {
        let slot = start + 4 * row;
        let Some(index) = inventory.items.iter().position(|i| i.mode == mode::BELT && i.pos.0 == slot) else { continue };
        if dest != slot {
            let mut item = inventory.items.remove(index);
            item.pos = (dest, 0);
            item.flags |= flag::SORTED | flag::RELOAD;
            item.flags &= !flag::DISABLED;
            let guid = item.guid;
            inventory.items.push(item);
            inventory.refresh = true;
            // Keep already queued items in place.
            if !inventory.updates.iter().any(|&(g, _)| g == guid) {
                inventory.updates.push((guid, Update::UnitEx(action::UPDATE_STATS)));
            }
        }
        dest += 4;
    }
}

/// Apply consumable effects after validating all changes. Simple effects skip the class bonus and
/// attribute roll.
fn apply_consumable_effects(
    data: &super::ground::LootData,
    row: &super::tables::ItemRow,
    drinker: &mut Drinker<'_>,
    simple: bool,
    out: &mut BeltUse,
) -> Result<bool, &'static str> {
    let tables = &data.tables;
    let stat_count = tables.stat_save.len() as i32;
    let frame = drinker.frame as i32;
    let len = calc::evaluate_item_formula(&data.items_code, row.spell_len(), drinker);
    let state = i32::from(row.state());
    let mut remaining = 0;
    if len > 0 {
        if state <= 0 || state >= data.states_count {
            return Ok(false);
        }
        // Read the full potion state list.
        if let Some(list) = potion_list(drinker.vitals, state) {
            remaining = list.expire_frame.wrapping_sub(frame);
        }
    }
    let mut applied = false;
    let mut hp_modified = false;
    for i in 0..3 {
        let stat = i32::from(row.spell_stat(i));
        if stat < 0 || stat >= stat_count {
            break;
        }
        let cost = &tables.stat_save[stat as usize];
        let mut value = calc::evaluate_item_formula(&data.items_code, row.spell_calc(i), drinker);
        let max_stat = match stat {
            unit_stat::HPREGEN | unit_stat::HITPOINTS => {
                if stat == unit_stat::HPREGEN {
                    value = value.wrapping_shl(8);
                }
                if !simple {
                    value = life_bonus(drinker.class_id, value);
                }
                Some(unit_stat::VITALITY)
            }
            unit_stat::MANARECOVERY | unit_stat::MANA => {
                if stat == unit_stat::MANARECOVERY {
                    value = value.wrapping_shl(8);
                }
                if !simple {
                    value = mana_bonus(drinker.class_id, value);
                }
                Some(unit_stat::ENERGY)
            }
            _ => None,
        };
        if let (Some(attrib_stat), false) = (max_stat, simple) {
            let attrib = drinker.stat(attrib_stat);
            if attrib > 0 {
                // Draw the selector before rolling modulo 100.
                let attrib = drinker.seed.draw_below(attrib);
                let roll = drinker.seed.draw_below(100);
                if (roll as i32) < ((attrib >> 1) as i32) {
                    value = value.wrapping_mul(2);
                }
            }
        }
        if value <= 0 {
            continue;
        }
        let mut scaled = scale_gain(value, cost.val_shift);
        match stat {
            unit_stat::HITPOINTS => {
                hp_modified = true;
                scaled = blood_golem_life_leech(&mut drinker.blood_golem, scaled);
            }
            unit_stat::HPREGEN => {
                scaled = blood_golem_life_leech(&mut drinker.blood_golem, scaled);
            }
            _ => {}
        }
        if len <= 0 {
            if !matches!(stat, unit_stat::HITPOINTS | unit_stat::MANA | unit_stat::STAMINA) {
                applied |= add_permanent_stat(drinker, cost, stat as u32, scaled, stat_count, out);
                continue;
            }
            // Cap instant gains at the stat's configured maximum.
            let current = drinker.stat(stat);
            let cap = drinker.stat(i32::from(cost.max_stat));
            if i32::from(cost.max_stat) < stat_count && current.wrapping_add(scaled) > cap {
                scaled = cap.wrapping_sub(current);
            }
            let value = current.wrapping_add(scaled);
            match stat {
                unit_stat::HITPOINTS => drinker.vitals.hitpoints = value,
                unit_stat::MANA => drinker.vitals.mana = value,
                _ => drinker.vitals.stamina = value,
            }
        } else {
            let (list_stat, gfx) = if state == i32::from(STATE_HEALTHPOT) {
                (unit_stat::HPREGEN, GFX_HEALTHPOT)
            } else {
                (unit_stat::MANARECOVERY, GFX_MANAPOT)
            };
            if stat != list_stat {
                return Err("ItemApplyConsumableEffects timed stat other than the potion list stat");
            }
            let delay = frame.wrapping_add(remaining).wrapping_add(len);
            let slot = if gfx == GFX_HEALTHPOT { &mut drinker.vitals.health_pot } else { &mut drinker.vitals.mana_pot };
            if slot.is_none() {
                // Attach a timed list, activate its state and queue the unit for an update.
                *slot = Some(PotionList {
                    regen: 0,
                    expire_frame: delay,
                    send: StateStat {
                        stat: stat as u16,
                        send_bits: cost.send_bits,
                        send_param_bits: cost.send_param_bits,
                        signed: cost.signed(),
                    },
                });
                drinker.vitals.state_gfx |= gfx;
                out.link = true;
            }
            let list = slot.as_mut().expect("potion list");
            // Update the timeout and read the existing base value.
            list.expire_frame = delay;
            let current = list.regen;
            if i == 0 {
                out.expiry = Some(delay as u32);
            }
            let total = len.wrapping_add(remaining);
            if total > 0 {
                // Replacing the list value also updates the unit stat.
                let new = current.wrapping_mul(remaining).wrapping_add(scaled) / total;
                list.regen = new;
                let delta = new.wrapping_sub(current);
                if gfx == GFX_HEALTHPOT {
                    drinker.vitals.hpregen = drinker.vitals.hpregen.wrapping_add(delta);
                } else {
                    drinker.vitals.manarecovery = drinker.vitals.manarecovery.wrapping_add(delta);
                }
            }
        }
        applied = true;
    }
    if hp_modified {
        let pct = vitals::hp_percent128(drinker.vitals);
        if (i32::from(drinker.vitals.last_sent_hp_pct) - i32::from(pct)).abs() > 4 {
            out.staged_health = Some(pct);
            drinker.vitals.last_sent_hp_pct = pct;
        }
    }
    Ok(applied)
}

/// Add an instant spell 3 gain to a stat outside life, mana and stamina, up to its limits: the
/// `maxstat` value and the carried or stash gold limit bound the full value, the class's last
/// experience threshold the experience total, and the width of a stat kept in the character save
/// the base value. Return false when no gain fits.
fn add_permanent_stat(
    drinker: &mut Drinker<'_>,
    cost: &super::tables::StatSave,
    stat: u32,
    gain: i32,
    stat_count: i32,
    out: &mut BeltUse,
) -> bool {
    if stat == EXPERIENCE {
        let current = i64::from(drinker.stat(stat as i32) as u32);
        let gain = i64::from(gain).min(i64::from(drinker.experience_cap) - current);
        if gain <= 0 {
            return false;
        }
        drinker.stats.insert(stat, (current + gain) as u32 as i32);
        out.experience = out.experience.wrapping_add(gain as u32);
        return true;
    }
    let full = i64::from(drinker.stat(stat as i32));
    let base = i64::from(drinker.base_stat(stat as i32));
    let mut room = i64::from(i32::MAX) - full.max(base);
    let full_limit = match stat {
        GOLD => Some(i64::from(drinker.stat(unit_stat::LEVEL)) * GOLD_PER_LEVEL),
        GOLDBANK => Some(STASH_GOLD_LIMIT),
        _ if i32::from(cost.max_stat) < stat_count => Some(i64::from(drinker.stat(i32::from(cost.max_stat)))),
        _ => None,
    };
    if let Some(limit) = full_limit {
        room = room.min(limit - full);
    }
    if cost.character_saved() {
        room = room.min(cost.character_save_max() - base);
    }
    let gain = i64::from(gain).min(room);
    if gain <= 0 {
        return false;
    }
    let gain = gain as i32;
    drinker.add_permanent(stat, gain);
    match stat {
        GOLD => out.gold = out.gold.wrapping_add(gain),
        _ => out.base_stat_adds.push((stat, gain)),
    }
    true
}

/// Scale a positive formula value by `ValShift`, saturating at `i32::MAX`.
fn scale_gain(value: i32, shift: u8) -> i32 {
    if shift >= 32 { i32::MAX } else { (i64::from(value) << shift).min(i64::from(i32::MAX)) as i32 }
}

/// Find the active list for a potion state.
fn potion_list(vitals: &PlayerVitals, state: i32) -> Option<PotionList> {
    if state == i32::from(STATE_HEALTHPOT) {
        vitals.health_pot
    } else if state == i32::from(STATE_MANAPOT) {
        vitals.mana_pot
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_bonuses_follow_item_rules() {
        // Classes 0, 3, 6 and 7 (Warlock) receive 1.5 times life; Barbarians receive double.
        assert_eq!([0, 1, 2, 3, 4, 5, 6, 7].map(|c| life_bonus(c, 100)), [150, 100, 100, 150, 200, 100, 150, 150]);
        // Sorceresses, necromancers, druids and warlocks receive double mana; classes 0, 3 and 6 receive 1.5 times.
        assert_eq!([0, 1, 2, 3, 4, 5, 6, 7].map(|c| mana_bonus(c, 100)), [150, 200, 200, 150, 100, 200, 150, 200]);
        assert_eq!(life_bonus(0, 7), 10, "(v >> 1) + v");
    }

    #[test]
    fn critical_potion_rolls_double_life_or_mana_and_stack_duration_and_rate() {
        use crate::item::ground::LootData;
        use crate::item::tables::{ITEMS_STRIDE, ItemRow, ItemTables, StatSave};

        // Compiled item calc bytecode: offset 0 is reserved (empty), offset 1 -> 100, offset 4 -> 30.
        let items_code = vec![0x00, 0x07, 100, 0x00, 0x07, 30, 0x00];
        let make_row = |state: i16, stat: i16| {
            let mut bytes = vec![0u8; ITEMS_STRIDE];
            bytes[0x98..0x9a].copy_from_slice(&state.to_le_bytes());
            bytes[0x9e..0xa0].copy_from_slice(&stat.to_le_bytes());
            bytes[0xa0..0xa2].copy_from_slice(&(-1i16).to_le_bytes());
            bytes[0xa2..0xa4].copy_from_slice(&(-1i16).to_le_bytes());
            // spell_calc(0) = offset 4 (30), spell_len = offset 1 (100)
            bytes[0xa4..0xa8].copy_from_slice(&4u32.to_le_bytes());
            bytes[0xb0..0xb4].copy_from_slice(&1u32.to_le_bytes());
            ItemRow(bytes)
        };
        let hp_row = make_row(STATE_HEALTHPOT as i16, unit_stat::HPREGEN as i16);
        let mp_row = make_row(STATE_MANAPOT as i16, unit_stat::MANARECOVERY as i16);

        let mut stat_save = vec![StatSave::default(); 80];
        stat_save[unit_stat::HPREGEN as usize].val_shift = 0;
        stat_save[unit_stat::MANARECOVERY as usize].val_shift = 0;
        let mut tables = ItemTables::synthetic(vec![hp_row.clone(), mp_row.clone()], vec![], vec![]);
        tables.stat_save = stat_save;
        let mut data = LootData::new(tables);
        data.items_code = items_code;
        data.states_count = 128;

        let drink_once = |row: &ItemRow, class_id: i32, vit: i32, enr: i32, seed_lo: u32, frame: u32, vitals: &mut PlayerVitals| {
            let mut seed = Seed::from_words(seed_lo, 0x1234_5678);
            let mut states = UnitStates::default();
            let rules = StateRules::default();
            let mut drinker = Drinker {
                guid: 1,
                class_id,
                stats: std::collections::BTreeMap::from([(0, 10), (1, enr), (2, 10), (3, vit), (12, 10)]),
                base_stats: std::collections::BTreeMap::from([(0, 10), (1, enr), (2, 10), (3, vit), (12, 10)]),
                experience_cap: 0,
                expansion: true,
                seed: &mut seed,
                vitals,
                frame,
                in_town: false,
                trade_blocks_use: false,
                states: &mut states,
                state_rules: &rules,
                merc: None,
                blood_golem: None,
                quest_record: &[],
                other_scroll_bonus: 0,
                town_portal: None,
            };
            let mut out = BeltUse::default();
            assert!(apply_consumable_effects(&data, row, &mut drinker, false, &mut out).unwrap());
        };

        // Sorceress (1x life, 2x mana): base hp = 30 << 8 = 7680 over 100 frames => rate 76 (normal) or 153 (crit 2x).
        let mut saw_normal_hp = false;
        let mut saw_crit_hp = false;
        for seed_lo in 1u32..200 {
            let mut vitals = PlayerVitals { max_life: 500 << 8, hitpoints: 100 << 8, ..Default::default() };
            drink_once(&hp_row, 1, 200, 200, seed_lo, 10, &mut vitals);
            let pot = vitals.health_pot.expect("health pot active");
            assert_eq!(pot.expire_frame, 110);
            match pot.regen {
                76 => saw_normal_hp = true,
                153 => saw_crit_hp = true,
                other => panic!("unexpected hp regen rate {other}"),
            }
            if saw_normal_hp && saw_crit_hp {
                break;
            }
        }
        assert!(saw_normal_hp && saw_crit_hp, "vitality must produce both normal and 2x critical healing procs");

        // Warlock (2x mana): base mp = 60 << 8 = 15360 over 100 frames => rate 153 (normal) or 307 (crit 2x).
        let mut saw_normal_mp = false;
        let mut saw_crit_mp = false;
        for seed_lo in 1u32..200 {
            let mut vitals = PlayerVitals { max_mana: 500 << 8, mana: 100 << 8, ..Default::default() };
            drink_once(&mp_row, 7, 200, 200, seed_lo, 10, &mut vitals);
            let pot = vitals.mana_pot.expect("mana pot active");
            assert_eq!(pot.expire_frame, 110);
            match pot.regen {
                153 => saw_normal_mp = true,
                307 => saw_crit_mp = true,
                other => panic!("unexpected mp regen rate {other}"),
            }
            if saw_normal_mp && saw_crit_mp {
                break;
            }
        }
        assert!(saw_normal_mp && saw_crit_mp, "energy must produce both normal and 2x critical mana procs");

        // Stacking two healing potions with 0 vitality (no crit): durations add and rate blends cleanly.
        let mut vitals = PlayerVitals { max_life: 500 << 8, hitpoints: 100 << 8, ..Default::default() };
        drink_once(&hp_row, 1, 0, 0, 1, 10, &mut vitals);
        let first = vitals.health_pot.unwrap();
        assert_eq!((first.expire_frame, first.regen), (110, 76));
        drink_once(&hp_row, 1, 0, 0, 1, 60, &mut vitals); // 50 frames remaining + 100 new = 150 frames -> expire 210
        let second = vitals.health_pot.unwrap();
        assert_eq!(second.expire_frame, 210);
        assert_eq!(second.regen, (76 * 50 + (30 << 8)) / 150);
    }

    #[test]
    fn instant_gains_outside_the_vitals_stop_at_each_stat_limit() {
        use crate::item::permanent_consumable_tests::{
            COUNTER, EXPERIENCE, GEARED, GEARED_MAX, GOLDBANK, LEVEL, NEWSKILLS, SIGNED, STATPTS, WIDE, WIDE_SAVED, fixture, row,
        };

        let data = fixture(|f| {
            vec![
                row(b"pts ", &[(STATPTS, f.points_until_500), (COUNTER, f.points_until_501)]),
                row(b"skl ", &[(NEWSKILLS, f.one)]),
                row(b"bnk ", &[(GOLDBANK, f.bank)]),
                row(b"exp ", &[(EXPERIENCE, f.experience)]),
                row(b"sgn ", &[(SIGNED, f.one)]),
                row(b"gea ", &[(GEARED, f.bank)]),
                row(b"wid ", &[(WIDE, f.bank)]),
                row(b"wsv ", &[(WIDE_SAVED, f.bank)]),
            ]
        });
        let drink_with = |index: usize, stats: &[(u32, i32)], base: &[(u32, i32)]| {
            let (mut seed, mut states, rules) = (Seed::from_words(1, 2), UnitStates::default(), StateRules::default());
            let mut vitals = PlayerVitals::default();
            let mut drinker = Drinker {
                guid: 1,
                class_id: 0,
                stats: stats.iter().copied().collect(),
                base_stats: base.iter().copied().collect(),
                experience_cap: 10_000,
                expansion: true,
                seed: &mut seed,
                vitals: &mut vitals,
                frame: 100,
                in_town: false,
                trade_blocks_use: false,
                states: &mut states,
                state_rules: &rules,
                merc: None,
                blood_golem: None,
                quest_record: &[],
                other_scroll_bonus: 0,
                town_portal: None,
            };
            let mut out = BeltUse::default();
            let applied = apply_consumable_effects(&data, &data.tables.items[index], &mut drinker, false, &mut out).unwrap();
            (applied, out.base_stat_adds, out.experience)
        };
        let drink = |index: usize, stats: &[(u32, i32)]| drink_with(index, stats, stats);
        // Each slot reads the arbitrary counter stat. At 500 only the counter still moves.
        assert_eq!(drink(0, &[(COUNTER, 0)]), (true, vec![(STATPTS, 1), (COUNTER, 1)], 0));
        assert_eq!(drink(0, &[(COUNTER, 500)]), (true, vec![(COUNTER, 1)], 0));
        assert_eq!(drink(0, &[(COUNTER, 501)]), (false, vec![], 0));
        // Unspent skill points stop at the 8-bit save width.
        assert_eq!(drink(1, &[(NEWSKILLS, 254)]), (true, vec![(NEWSKILLS, 1)], 0));
        assert_eq!(drink(1, &[(NEWSKILLS, 255)]), (false, vec![], 0));
        assert_eq!(drink(2, &[(GOLDBANK, 2_497_000)]), (true, vec![(GOLDBANK, 3000)], 0));
        assert_eq!(drink(2, &[(GOLDBANK, 2_500_000)]), (false, vec![], 0));
        assert_eq!(drink(3, &[(LEVEL, 10), (EXPERIENCE, 9_000)]), (true, vec![], 1000));
        assert_eq!(drink(3, &[(LEVEL, 10), (EXPERIENCE, 10_000)]), (false, vec![], 0));
        // A signed 8-bit saved stat stops at 127.
        assert_eq!(drink(4, &[(SIGNED, 126)]), (true, vec![(SIGNED, 1)], 0));
        assert_eq!(drink(4, &[(SIGNED, 127)]), (false, vec![], 0));
        // `maxstat` bounds the full value and the 12-bit save field the base value; the tighter wins.
        assert_eq!(drink_with(5, &[(GEARED, 100), (GEARED_MAX, 150)], &[(GEARED, 4090)]), (true, vec![(GEARED, 5)], 0));
        assert_eq!(drink_with(5, &[(GEARED, 100), (GEARED_MAX, 150)], &[(GEARED, 90)]), (true, vec![(GEARED, 50)], 0));
        assert_eq!(drink_with(5, &[(GEARED, 4100), (GEARED_MAX, 9000)], &[(GEARED, 4094)]), (true, vec![(GEARED, 1)], 0));
        assert_eq!(drink_with(5, &[(GEARED, 4090), (GEARED_MAX, 9000)], &[(GEARED, 4095)]), (false, vec![], 0));
        // A shift past the value width saturates instead of wrapping.
        assert_eq!(drink(6, &[]), (true, vec![(WIDE, i32::MAX)], 0));
        assert_eq!(drink(6, &[(WIDE, 7)]), (true, vec![(WIDE, i32::MAX - 7)], 0));
        // An unsigned 32-bit saved stat stays a positive `i32`.
        assert_eq!(drink(7, &[(WIDE_SAVED, i32::MAX - 3000)]), (true, vec![(WIDE_SAVED, 3000)], 0));
        assert_eq!(drink(7, &[(WIDE_SAVED, i32::MAX)]), (false, vec![], 0));
    }

    #[test]
    fn character_save_maxima_follow_the_signed_flag_and_the_base_stat_width() {
        let cost = |csv_bits, flags| crate::item::tables::StatSave { csv_bits, flags, ..Default::default() };
        let signed = 1 << 13;
        assert_eq!(cost(8, 0).character_save_max(), 255);
        assert_eq!(cost(8, signed).character_save_max(), 127);
        assert_eq!(cost(1, signed).character_save_max(), 0);
        assert_eq!(cost(32, signed).character_save_max(), i64::from(i32::MAX));
        assert_eq!(cost(32, 0).character_save_max(), i64::from(i32::MAX));
        assert_eq!(cost(31, 0).character_save_max(), i64::from(i32::MAX));
    }

    #[test]
    fn value_shifts_saturate_at_the_stat_width() {
        assert_eq!(scale_gain(3, 2), 12);
        assert_eq!(scale_gain(1 << 20, 11), i32::MAX);
        assert_eq!(scale_gain(1, 31), i32::MAX);
        assert_eq!(scale_gain(i32::MAX, 40), i32::MAX);
        assert_eq!(scale_gain(1, 255), i32::MAX);
    }

    #[test]
    fn formulas_read_base_stats_modifiers_or_full_stats_by_mode() {
        let (mut seed, mut states, rules) = (Seed::from_words(1, 2), UnitStates::default(), StateRules::default());
        let mut vitals = PlayerVitals { max_mana: 40 << 8, ..PlayerVitals::default() };
        let mut drinker = Drinker {
            guid: 1,
            class_id: 0,
            stats: std::collections::BTreeMap::from([(0, 35)]),
            base_stats: std::collections::BTreeMap::from([(0, 30)]),
            experience_cap: 0,
            expansion: true,
            seed: &mut seed,
            vitals: &mut vitals,
            frame: 100,
            in_town: false,
            trade_blocks_use: false,
            states: &mut states,
            state_rules: &rules,
            merc: None,
            blood_golem: None,
            quest_record: &[],
            other_scroll_bonus: 0,
            town_portal: None,
        };
        assert_eq!((drinker.stat_by_type(0, 1), drinker.stat_by_type(0, 2), drinker.stat_by_type(0, 0)), (30, 5, 35));
        assert_eq!((drinker.stat_by_type(unit_stat::MAXMANA, 1), drinker.stat_by_type(unit_stat::MAXMANA, 0)), (40 << 8, 40 << 8));
    }

    /// Group zero leaves states intact. Other groups clear matching lists, including the requested
    /// state only in removal mode.
    #[test]
    fn update_state_clears_the_group() {
        let rules = StateRules { flags: vec![0; 8], stats: Vec::new(), ..Default::default() };
        let groups = [0i16, 3, 3, 0, 3, 5, 0, 0];
        let mut states = UnitStates::default();
        for state in [1u32, 2, 3, 4, 5] {
            let mut list = StatList::new(2, 100, 0, 1);
            list.state = state;
            states.set(&rules, state, true);
            states.attach(list);
        }
        assert!(!update_state(&groups, &rules, &mut states, 3, false), "group 0");
        assert!(update_state(&groups, &rules, &mut states, 2, false));
        let on: Vec<u32> = (0..8).filter(|&s| states.get(s)).collect();
        assert_eq!(on, vec![2, 3, 5]);
        assert_eq!(states.lists.iter().map(|l| l.state).collect::<Vec<_>>(), vec![2, 3, 5]);
        assert!(update_state(&groups, &rules, &mut states, 2, true));
        assert!(!states.get(2) && states.by_state(2).is_none());
        assert!(!update_state(&groups, &rules, &mut states, 9, false), "out of range");
    }
}
