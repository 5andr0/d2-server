//! Serialize network and save items least significant bit first. Save records include a 0x4D4A
//! header, initial seed, realm data and modifier lists even for unidentified items. Extended
//! records carry quality fields, names and modifiers in item, partial-set and runeword order.

use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_items::item_codec::grouped;

use super::affix::{self, ModList};
use super::drop::quality;
use super::generate::{Item, flag, mode, stat};
use super::pickup::UNIT_ITEM;
use super::runeword;
use super::tables::{ItemTables, item_type};

/// The Fog bit writer.
#[derive(Default)]
pub(crate) struct BitWriter {
    bytes: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    /// Write the low `width` bits least significant first.
    pub(crate) fn write(&mut self, value: u32, width: u32) {
        for bit in 0..width {
            if self.bits % 8 == 0 {
                self.bytes.push(0);
            }
            if (value >> bit) & 1 != 0 {
                *self.bytes.last_mut().expect("byte") |= 1 << (self.bits % 8);
            }
            self.bits += 1;
        }
    }

    /// Clamp unsigned values to the field width.
    pub(crate) fn clamped(&mut self, width: u32, value: u32) {
        let value = if width != 32 { value.min((1u32 << (width & 31)) - 1) } else { value };
        self.write(value, width);
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

fn stat_field(w: &mut BitWriter, tables: &ItemTables, id: u32, value: i32) -> Option<()> {
    let save = tables.stat_save.get(id as usize)?;
    w.clamped(u32::from(save.save_bits), (value.wrapping_add(save.save_add)) as u32);
    Some(())
}

/// Include the requested flags for this network record only.
pub(crate) fn serialize_item(tables: &ItemTables, item: &Item, extra_flags: u32) -> Option<Vec<u8>> {
    serialize(tables, item, extra_flags, false)
}

/// Write a save record followed by byte-aligned socket filler records.
pub(crate) fn serialize_item_save(tables: &ItemTables, item: &Item) -> Option<Vec<u8>> {
    let mut out = serialize(tables, item, 0, true)?;
    for child in &item.socketed {
        out.extend(serialize_item_save(tables, child)?);
    }
    Some(out)
}

fn serialize(tables: &ItemTables, item: &Item, extra_flags: u32, save: bool) -> Option<Vec<u8>> {
    let row = tables.item(item.class_id)?;
    let mut flags = (item.flags | extra_flags) & 0xFFF7_FFFF | flag::SAVED;
    if row.compact_save() {
        flags |= flag::COMPACT;
    }
    let mut w = BitWriter::default();
    if save {
        w.write(0x4D4A, 16);
    } else if flags & flag::IDENTIFIED == 0 {
        flags &= !flag::SOCKETED;
    }
    w.write(flags, 32);
    if flags & flag::COMPACT != 0 {
        simple_item(&mut w, tables, item, save)?;
    } else {
        complex_item(&mut w, tables, item, flags, save)?;
    }
    Some(w.into_bytes())
}

fn position(w: &mut BitWriter, item: &Item) {
    if item.mode == mode::GROUND || item.mode == mode::DROPPED {
        w.write((item.pos.0 as u32).min(0xFFFF), 16);
        w.write((item.pos.1 as u32).min(0xFFFF), 16);
    } else {
        w.write(u32::from(item.body_loc).min(0xF), 4);
        w.write((item.pos.0 as u32).min(0xF), 4);
        w.write((item.pos.1 as u32).min(0xF), 4);
        // Add one to the page byte so 0xFF wraps to zero.
        let page = item.page.wrapping_add(1) as i8;
        w.write((page as i32 as u32).min(7), 3);
    }
}

fn header(w: &mut BitWriter, item: &Item) {
    w.write(u32::from(item.version).min(0x3FF), 10);
    w.write(u32::from(item.mode).min(7), 3);
    position(w, item);
}

/// Clamp name characters to seven bits and append a zero terminator.
fn player_name(w: &mut BitWriter, name: &[u8]) {
    for &c in name.iter().take_while(|&&c| c != 0) {
        // (int)(char)c clamped unsigned: high characters write 0x7F.
        w.clamped(7, c as i8 as i32 as u32);
    }
    w.write(0, 7);
}

/// Write the victim's class in three bits, level in seven bits and then the name.
fn ear(w: &mut BitWriter, item: &Item) {
    w.clamped(3, item.file_index as u32);
    w.clamped(7, u32::from(item.named.ear_level));
    player_name(w, &item.named.name);
}

/// A nonzero second realm word enables both words and a trailing zero word. Otherwise write one
/// zero bit.
fn realm(w: &mut BitWriter, item: &Item) {
    let (first, second) = item.named.realm;
    if second != 0 {
        w.write(1, 1);
        w.write(first, 32);
        w.write(second, 32);
        w.write(0, 32);
    } else {
        w.write(0, 1);
    }
}

/// Write a compact item record.
fn simple_item(w: &mut BitWriter, tables: &ItemTables, item: &Item, save: bool) -> Option<()> {
    let row = tables.item(item.class_id)?;
    header(w, item);
    // The ear branch reads the unit data flags, not the serialized flags.
    if item.flags & flag::BODYPART != 0 {
        ear(w, item);
    } else {
        w.write(row.code(), 32);
        if tables.is_a(item.class_id, item_type::GOLD) {
            let gold = current(item, stat::GOLD);
            w.write(u32::from(gold >= 0x1000), 1);
            w.clamped(if gold >= 0x1000 { 32 } else { 12 }, gold as u32);
        }
    }
    if row.quest() && row.quest_diff_check() {
        let save = tables.stat_save.get(stat::QUESTITEMDIFFICULTY as usize)?;
        let value = (current(item, stat::QUESTITEMDIFFICULTY) >> (save.val_shift & 31)).wrapping_add(save.save_add);
        w.clamped(u32::from(save.save_bits), value as u32);
    }
    if save {
        realm(w, item);
    }
    Some(())
}

/// Combine the base value with active modifier lists.
fn current(item: &Item, id: u32) -> i32 {
    item.stat(id).wrapping_add(affix::mod_total(item, id))
}

/// One magic affix id in its 11-bit field: prefix and automagic ids drop their table offset.
fn affix_field(id: u16, start: usize) -> u32 {
    let id = u32::from(id);
    if id as i32 > start as i32 { id - start as u32 } else { id }
}

/// Write an extended item record.
fn complex_item(w: &mut BitWriter, tables: &ItemTables, item: &Item, flags: u32, save: bool) -> Option<()> {
    let row = tables.item(item.class_id)?;
    let a = &tables.affix;
    header(w, item);
    w.write(row.code(), 32);
    // Count socket fillers in the item's inventory.
    w.write((item.socketed.len() as u32).min(7), 3);
    if save {
        w.write(item.init_seed, 32);
    }
    // Native bosses can drop items above the player level cap. Keep the
    // level used for unique selection and native saves in the live record.
    let level = if tables.is_native() {
        if item.item_level > 0x7f {
            return None;
        }
        item.item_level.max(1)
    } else {
        item.item_level.clamp(1, 99)
    };
    w.write(level as u32, 7);
    let quality = item.quality;
    w.write((quality.max(0) as u32).min(0xF), 4);
    let var = tables.item_type_row(item.item_type).map_or(0, |t| t.var_inv_gfx());
    w.write(u32::from(var != 0), 1);
    if var != 0 {
        w.write(u32::from(item.variant).min(7), 3);
    }
    let auto = affix_field(item.auto_magic, a.automagic_start) as u16;
    w.write(u32::from(auto != 0), 1);
    if auto != 0 {
        w.clamped(11, u32::from(auto));
    }
    let identified = save || flags & flag::IDENTIFIED != 0;
    let mut reset = false;
    match quality {
        quality::LOW | quality::SUPERIOR => w.clamped(3, item.file_index as u32),
        quality::RARE | 8 => {
            if identified {
                w.clamped(8, u32::from(item.rare_prefix));
                w.clamped(8, u32::from(item.rare_suffix));
            }
            for k in 0..3 {
                let prefix = affix_field(item.prefixes[k], a.prefix_start);
                if prefix as i16 != 0 {
                    w.write(1, 1);
                    w.clamped(11, u32::from(prefix as u16));
                } else {
                    w.write(0, 1);
                }
                let suffix = item.suffixes[k];
                if suffix != 0 {
                    w.write(1, 1);
                    w.clamped(11, u32::from(suffix));
                } else {
                    w.write(0, 1);
                }
            }
        }
        9 => {
            if identified {
                w.clamped(8, u32::from(item.rare_prefix));
                w.clamped(8, u32::from(item.rare_suffix));
            }
        }
        quality::MAGIC => {
            if identified {
                w.clamped(11, u32::from(affix_field(item.prefixes[0], a.prefix_start) as u16));
                w.clamped(11, u32::from(item.suffixes[0]));
            }
        }
        quality::SET | quality::UNIQUE => {
            if identified {
                w.clamped(12, if item.file_index < 0 { 0xFFF } else { item.file_index as u32 });
            }
        }
        _ => {
            reset = quality != quality::NORMAL;
            if tables.is_charm(item.class_id) && identified {
                let mut id = affix_field(item.prefixes[0], a.prefix_start);
                w.write(u32::from(id as i16 != 0), 1);
                if id as i16 == 0 {
                    id = u32::from(item.suffixes[0]);
                }
                w.clamped(11, u32::from(id as u16));
            }
            if tables.is_a(item.class_id, item_type::BODY_PART) && !tables.is_a(item.class_id, item_type::PLAYER_BODY_PART) {
                w.clamped(10, item.file_index as u32);
            }
            if tables.is_a(item.class_id, item_type::SCROLL) || tables.is_a(item.class_id, item_type::BOOK) {
                w.clamped(5, u32::from(item.suffixes[0]));
            }
        }
    }
    // The runeword, ear and name fields read the unit data flags.
    let runeword = item.flags & flag::RUNEWORD != 0;
    if runeword {
        let id = runeword::calculate_runeword(tables, item).map_or(0xFFFF, |r| u32::from(r.string_id));
        w.clamped(16, id);
    }
    if item.flags & flag::BODYPART != 0 {
        ear(w, item);
    } else if item.flags & flag::PLAYERNAME != 0 {
        player_name(w, &item.named.name);
    }
    if save {
        realm(w, item);
    }
    if tables.is_a(item.class_id, item_type::ANY_ARMOR) {
        stat_field(w, tables, stat::ARMORCLASS, item.stat(stat::ARMORCLASS))?;
        let max = item.stat(stat::MAXDURABILITY);
        stat_field(w, tables, stat::MAXDURABILITY, max)?;
        if max != 0 {
            stat_field(w, tables, stat::DURABILITY, current(item, stat::DURABILITY))?;
        }
    } else if tables.is_a(item.class_id, item_type::WEAPON) {
        let max = item.stat(stat::MAXDURABILITY);
        stat_field(w, tables, stat::MAXDURABILITY, max)?;
        if max != 0 {
            stat_field(w, tables, stat::DURABILITY, current(item, stat::DURABILITY))?;
        }
    } else if tables.is_a(item.class_id, item_type::GOLD) {
        let gold = current(item, stat::GOLD);
        w.write(u32::from(gold >= 0x1000), 1);
        w.clamped(if gold >= 0x1000 { 32 } else { 12 }, gold as u32);
    }
    if row.stackable() {
        w.write((current(item, stat::QUANTITY) as u32).min(0x1FF), 9);
    }
    // An unidentified item hides the socket flag in the header, but its
    // socket count still follows the base stats before the modifier lists.
    if item.flags & flag::SOCKETED != 0 {
        let save_row = tables.stat_save.get(stat::ITEM_NUMSOCKETS as usize)?;
        w.clamped(u32::from(save_row.save_bits), item.stat(stat::ITEM_NUMSOCKETS) as u32);
    }
    if !save && flags & flag::IDENTIFIED == 0 {
        return Some(());
    }
    let mut set_lists = 0usize;
    if quality == quality::SET {
        let mut mask = 0u32;
        for (k, &state) in affix::SET_STATES.iter().enumerate() {
            if affix::get_stat_list(item, state, 0x2040).or_else(|| affix::get_stat_list(item, state, 0x40)).is_some() {
                set_lists = k + 1;
                mask += 1 << k;
            }
        }
        w.clamped(5, mask);
    }
    // Write the item's own list, then partial set lists and the runeword list. With the runeword
    // flag set, even missing lists need a terminator.
    let count = set_lists as i32 + i32::from(runeword);
    for index in -1..count {
        let list = if index < 0 {
            affix::get_stat_list(item, 0, 0x40)
        } else if runeword && index == count - 1 {
            affix::find_list(item, runeword::STATE_RUNEWORD, 0x40)
        } else {
            let state = affix::SET_STATES[index as usize];
            affix::get_stat_list(item, state, 0x2040).or_else(|| affix::get_stat_list(item, state, 0x40))
        };
        if let Some(list) = list {
            if !reset {
                stat_list(w, tables, &item.mods[list])?;
            }
        }
        if index < 0 || list.is_some() || runeword {
            w.write(0x1FF, 9);
        }
    }
    Some(())
}

/// Write one modifier list.
fn stat_list(w: &mut BitWriter, tables: &ItemTables, list: &ModList) -> Option<()> {
    let mut seen = [0i32; 511];
    let raw = |id: u32| list.get(id, 0);
    for &(key, value) in list.stats.iter().take(0x1FF) {
        let id = key >> 16;
        let param = key & 0xFFFF;
        let save = tables.stat_save.get(id as usize)?;
        if save.save_bits == 0 {
            continue;
        }
        let partners = grouped(id);
        // A state may carry a layer that the item form cannot represent.
        // Refuse the native record before a layer can be dropped, capped
        // or mistaken for a grouped value already written by its leader.
        if tables.is_native()
            && param != 0
            && (!partners.is_empty()
                || !(1..=32).contains(&save.save_param_bits)
                || u64::from(param) >> save.save_param_bits != 0)
        {
            return None;
        }
        let v = value >> (save.val_shift & 31);
        if v == 0 || seen.get(id as usize).is_some_and(|&s| s == v) {
            continue;
        }
        w.write(id.min(0x1FF), 9);
        if id == 326 {
            continue;
        }
        if partners.is_empty() {
            if save.save_param_bits > 0 {
                w.clamped(save.save_param_bits as u32, param);
            }
            w.clamped(u32::from(save.save_bits), v.wrapping_add(save.save_add) as u32);
            continue;
        }
        w.clamped(u32::from(save.save_bits), v.wrapping_add(save.save_add) as u32);
        for &partner in partners {
            let partner_save = tables.stat_save.get(partner as usize)?;
            let value = raw(partner);
            seen[partner as usize] = value;
            w.clamped(u32::from(partner_save.save_bits), value.wrapping_add(partner_save.save_add) as u32);
        }
    }
    Some(())
}

/// Item actions for 0x9C and 0x9D messages.
pub(crate) mod action {
    pub(crate) const ADD_TO_GROUND: u8 = 0;
    pub(crate) const PICKED_FROM_GROUND: u8 = 1;
    pub(crate) const DROPPED_TO_GROUND: u8 = 2;
    /// Existing ground item entering view again.
    pub(crate) const ON_GROUND: u8 = 3;
    pub(crate) const PUT_IN_CONTAINER: u8 = 4;
    /// Remove from a container (0x9D action 5).
    pub(crate) const REMOVE_FROM_CONTAINER: u8 = 5;
    pub(crate) const EQUIP: u8 = 6;
    /// Swap the opposite arm item (0x9D).
    pub(crate) const EXCHANGE_OPPOSITE: u8 = 7;
    /// Unequip, including on death (0x9D).
    pub(crate) const UNEQUIP: u8 = 8;
    /// Swap equipped items (0x9D).
    pub(crate) const SWAP_BODY_ITEM: u8 = 9;
    pub(crate) const ADD_QUANTITY: u8 = 0x0A;
    /// Swap items in storage (0x9C).
    pub(crate) const SWAP_IN_CONTAINER: u8 = 0x0D;
    pub(crate) const PUT_IN_BELT: u8 = 0x0E;
    pub(crate) const REMOVE_FROM_BELT: u8 = 0x0F;
    /// Swap belt items (0x9C).
    pub(crate) const SWAP_IN_BELT: u8 = 0x10;
    pub(crate) const TO_CURSOR: u8 = 0x12;
    pub(crate) const ITEM_IN_SOCKET: u8 = 0x13;
    /// Equip from storage (0x9D).
    pub(crate) const MOVE_TO_BODYLOC: u8 = 0x14;
    /// Reload item stats (0x9D).
    pub(crate) const UPDATE_STATS: u8 = 0x15;
    /// Automatically unequip (0x9D).
    pub(crate) const AUTO_UNEQUIP: u8 = 0x11;
    /// Switch weapon sets (0x9D).
    pub(crate) const WEAPON_SWITCH: u8 = 0x17;
}

/// Owner-aware 0x9D item message with a 13-byte header. Size includes the header and item bits.
pub(crate) fn item_unit_packet(
    tables: &ItemTables,
    item: &Item,
    item_action: u8,
    extra_flags: u32,
    owner: (u8, u32),
) -> Option<Vec<u8>> {
    item_unit_message(tables, item, item_action, extra_flags, owner).map(|message| ServerMessage::ItemOwned(message).encode())
}

/// The largest 0x9C or 0x9D the server sends. A larger item message is never built: the item
/// does not serialize, like one the codec cannot write.
pub(crate) const ITEM_MESSAGE_LIMIT: usize = 0xFC;

/// The note of an item, or an item in its sockets, whose 0x9D would exceed
/// [`ITEM_MESSAGE_LIMIT`]. Such an item can only come from a save the client supplied; the
/// live world disconnects that client (`LiveWorld::kick`).
pub(crate) const OVERSIZED_ITEM: &str = "item message above the size limit";

/// Whether `item` or an item in its sockets serializes to a 0x9D above [`ITEM_MESSAGE_LIMIT`].
pub(crate) fn item_message_oversized(tables: &ItemTables, item: &Item) -> bool {
    serialize_item(tables, item, 0).is_some_and(|bits| bits.len() + 0xD > ITEM_MESSAGE_LIMIT)
        || item.socketed.iter().any(|child| item_message_oversized(tables, child))
}

/// The message of [`item_unit_packet`]; `None` above [`ITEM_MESSAGE_LIMIT`].
pub(crate) fn item_unit_message(
    tables: &ItemTables,
    item: &Item,
    item_action: u8,
    extra_flags: u32,
    owner: (u8, u32),
) -> Option<s2c::ItemOwned> {
    let bits = serialize_item(tables, item, extra_flags)?;
    if bits.len() + 0xD > ITEM_MESSAGE_LIMIT {
        return None;
    }
    let component = tables.item(item.class_id)?.component();
    Some(s2c::ItemOwned { action: item_action, component, item_id: item.guid, owner_type: owner.0, owner_id: owner.1, bits })
}

/// After the parent's 0x9C or 0x9D, recursively send fillers as 0x9D action 0x13 with the parent as
/// owner and flag 8 added. Skip removed parents and items without inventories. Return `None` if a
/// filler cannot serialize.
pub(crate) fn socketed_item_packets(tables: &ItemTables, parent: &Item, extra_flags: u32) -> Option<Vec<Vec<u8>>> {
    let messages = socketed_item_messages(tables, parent, extra_flags)?;
    Some(messages.into_iter().map(|message| ServerMessage::ItemOwned(message).encode()).collect())
}

/// The messages of [`socketed_item_packets`].
pub(crate) fn socketed_item_messages(tables: &ItemTables, parent: &Item, extra_flags: u32) -> Option<Vec<s2c::ItemOwned>> {
    let mut messages = Vec::new();
    if !tables.item(parent.class_id).is_some_and(|r| r.has_inv()) || extra_flags & flag::REMOVED != 0 {
        return Some(messages);
    }
    // Keep the flag set for subsequent fillers.
    let flags = extra_flags | 8;
    for child in &parent.socketed {
        messages.push(item_unit_message(tables, child, action::ITEM_IN_SOCKET, flags, (UNIT_ITEM, parent.guid))?);
        messages.extend(socketed_item_messages(tables, child, flags)?);
    }
    Some(messages)
}

/// Shop action 0x0B omits extra item data. Extended records stop after the header and normal item
/// code.
pub(crate) fn shop_item_packet(tables: &ItemTables, item: &Item) -> Option<Vec<u8>> {
    let crude = item.quality >= quality::MAGIC && item.flags & flag::IDENTIFIED == 0;
    if !crude {
        return item_packet(tables, item, 0x0B, 0);
    }
    let row = tables.item(item.class_id)?;
    let mut flags = item.flags & 0xFFF7_FFFF | flag::SAVED;
    if row.compact_save() {
        flags |= flag::COMPACT;
    }
    flags = flags & !flag::ETHEREAL | flag::CRUDE;
    if flags & flag::IDENTIFIED == 0 {
        flags &= !flag::SOCKETED;
    }
    let mut w = BitWriter::default();
    w.write(flags, 32);
    if flags & flag::COMPACT != 0 {
        simple_item(&mut w, tables, item, false)?;
    } else {
        header(&mut w, item);
        w.write(row.norm_code(), 32);
    }
    let bits = w.into_bytes();
    let size = bits.len() + 8;
    let mut packet = Vec::with_capacity(size);
    packet.extend_from_slice(&[0x9C, 0x0B, size as u8, row.component()]);
    packet.extend_from_slice(&item.guid.to_le_bytes());
    packet.extend_from_slice(&bits);
    Some(packet)
}

/// Item message 0x9C includes an eight-byte header and the item component as category.
pub(crate) fn item_packet(tables: &ItemTables, item: &Item, item_action: u8, extra_flags: u32) -> Option<Vec<u8>> {
    item_message(tables, item, item_action, extra_flags).map(|message| ServerMessage::ItemWorld(message).encode())
}

/// The message of [`item_packet`]; `None` above [`ITEM_MESSAGE_LIMIT`].
pub(crate) fn item_message(tables: &ItemTables, item: &Item, item_action: u8, extra_flags: u32) -> Option<s2c::ItemWorld> {
    let bits = serialize_item(tables, item, extra_flags)?;
    if bits.len() + 8 > ITEM_MESSAGE_LIMIT {
        return None;
    }
    // Component 6 denotes a dual-wielded secondary arm item, which ground loot cannot be.
    let category = tables.item(item.class_id)?.component();
    Some(s2c::ItemWorld { action: item_action, component: category, item_id: item.guid, bits })
}
