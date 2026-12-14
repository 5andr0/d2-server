//! Insert socket fillers, apply gem and rune properties and activate matching runewords.

use super::affix;
use super::generate::{Item, PAGE_NONE, flag, mode, stat};
use super::ground::Loot;
use super::pickup::{InteractTarget, Inventory, Status, Update};
use super::runeword::{self, STATE_RUNEWORD};
use super::serialize::action;
use super::stack::update_item_stats;
use super::tables::ItemTables;

/// Charged skill stat (0xCC).
const STAT_CHARGED_SKILL: u32 = 0xCC;

impl Item {
    /// A socket inventory has one row. Each accepted filler takes the next
    /// cell, regardless of its saved position or its previous inventory cell.
    pub(super) fn place_in_socket(&mut self, filled: usize) {
        self.mode = mode::SOCKETED;
        self.page = PAGE_NONE;
        self.body_loc = 0;
        self.pos = (filled as i32, 0);
    }
}

/// Check whether the filler belongs to a socketable type.
pub(crate) fn is_socketable(tables: &ItemTables, item: &Item) -> bool {
    tables.is_socket_filler(item.class_id)
}

pub(crate) fn has_restricted_filler(tables: &ItemTables, item: &Item) -> bool {
    item.socketed.iter().any(|child| tables.restricted_filler(child.item_type))
}

fn worn_restricted(tables: &ItemTables, items: &[Item], replacing: &[u8]) -> bool {
    items.iter().any(|other| {
        other.mode == mode::EQUIPMENT && !replacing.contains(&other.body_loc) && has_restricted_filler(tables, other)
    })
}

/// Restricted jewels share a single allowance across the wearer's equipment.
/// A stored item can be prepared while another is worn, but cannot take two.
pub(super) fn can_insert(tables: &ItemTables, inventory: &Inventory, parent: &Item, filler: &Item) -> bool {
    if !tables.restricted_filler(filler.item_type) {
        return true;
    }
    inventory.rotw && !has_restricted_filler(tables, parent)
        && (parent.mode != mode::EQUIPMENT || !worn_restricted(tables, &inventory.items, &[]))
}

/// Check the equipment that will remain after the move. Some arm swaps
/// also return the opposite item to the cursor or the backpack.
pub(super) fn can_wear(tables: &ItemTables, item: &Item, items: &[Item], replacing: &[u8]) -> bool {
    match item.socketed.iter().filter(|child| tables.restricted_filler(child.item_type)).count() {
        0 => true,
        1 => !worn_restricted(tables, items, replacing),
        _ => false,
    }
}

/// A completed recipe may have been socketed in a game that excluded it. Loading
/// uses the final rune's seed like cursor insertion, but never recharges the item.
pub(super) fn restore_runeword(tables: &ItemTables, item: &mut Item, ladder: bool) -> bool {
    restore_runeword_with(tables, item, ladder, |_| {})
}

pub(super) fn restore_runeword_with(tables: &ItemTables, item: &mut Item, ladder: bool, observe: impl FnMut(&affix::ModList)) -> bool {
    let required = flag::SOCKETED | flag::IDENTIFIED;
    let saved = item.flags & flag::RUNEWORD != 0;
    if item.socketed.is_empty()
        || (saved && (tables.is_native() || affix::find_list(item, STATE_RUNEWORD, 0x40).is_none()))
        || item.flags & required != required
        || !tables.item(item.class_id).is_some_and(|row| row.has_inv())
        || !item.socketed.iter().all(|f| f.flags & flag::IDENTIFIED != 0 && is_socketable(tables, f))
        || !runeword::calculate_runeword(tables, item).is_some_and(|row| row.craftable(ladder, false))
    {
        return false;
    }
    // Completing an eligible recipe refreshes the parent even when its
    // properties came from the save. Only a new roll adds skill bonuses.
    if !saved && !roll_runeword_with(tables, item, observe) {
        return false;
    }
    item.flags |= flag::RELOAD;
    item.flags &= !flag::DISABLED;
    !saved
}

/// Activate a matching runeword only once. Roll up to seven modifiers on the last rune's seed and
/// attach them to the container's runeword list (state 0xAB, flags 0x40).
pub(crate) fn roll_runeword(tables: &ItemTables, container: &mut Item) -> bool {
    roll_runeword_with(tables, container, |_| {})
}

fn roll_runeword_with(tables: &ItemTables, container: &mut Item, mut observe: impl FnMut(&affix::ModList)) -> bool {
    let Some(rune_row) = runeword::calculate_runeword(tables, container).cloned() else {
        return false;
    };
    if affix::find_list(container, STATE_RUNEWORD, 0x40).is_some() {
        return false;
    }
    container.flags |= flag::RUNEWORD;
    container.prefixes[0] = rune_row.string_id;
    let Some(mut last_filler) = container.socketed.pop() else {
        return false;
    };
    for prop in rune_row.props {
        if prop.code < 0 {
            break;
        }
        affix::apply_property_to(tables, container, &mut last_filler, 6, prop, STATE_RUNEWORD, 0x40);
        if let Some(index) = affix::find_list(container, STATE_RUNEWORD, 0x40) {
            observe(&container.mods[index]);
        }
    }
    container.socketed.push(last_filler);
    true
}

/// Refill depleted charged skills from the packed maximum above the low byte. Queue 0x3E for each
/// updated entry.
pub(crate) fn recharge_item(item: &mut Item, direct: &mut Vec<Vec<u8>>) {
    let guid = item.guid;
    for list in &mut item.mods {
        for &mut (key, ref mut value) in &mut list.stats {
            if key >> 16 != STAT_CHARGED_SKILL {
                continue;
            }
            let max = (*value >> 8) & 0xFF;
            let current = *value & 0xFF;
            if current < max {
                let recharged = (max & 0xFF) | (max << 8);
                *value = recharged;
                direct.push(update_item_stats(guid, true, STAT_CHARGED_SKILL, recharged as u32, (key & 0xFFFF) as u16));
            }
        }
    }
}

impl Loot {
    #[cfg(test)]
    pub(crate) fn socket_item(&mut self, client: usize, packet: &[u8], ladder_excluded: bool) -> Status {
        self.socket_item_in_game(client, packet, !ladder_excluded, false)
    }

    /// Validate the cursor filler and target container for 0x28. Trading with another player skips
    /// insertion.
    pub(crate) fn socket_item_in_game(&mut self, client: usize, packet: &[u8], ladder: bool, open_host: bool) -> Status {
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let gem_guid = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte 0x28"));
        let target_guid = u32::from_le_bytes(packet[5..9].try_into().expect("9-byte 0x28"));
        if self.on_cursor(client, gem_guid).is_none() {
            return Status::BadTarget;
        }
        // The target must belong to the player and be stored or equipped.
        let target_valid = self
            .inventory(client)
            .items
            .iter()
            .any(|i| i.guid == target_guid && matches!(i.mode, mode::CONTAINER | mode::EQUIPMENT));
        if !target_valid {
            return Status::BadTarget;
        }
        // A player interaction reports success without inserting anything.
        if self.inventory(client).interact_target == InteractTarget::Player {
            return Status::Ok;
        }
        let (ok, bad_params) = self.put_item_in_item(client, gem_guid, target_guid, true, true, true, true, ladder, open_host);
        if !ok && bad_params { Status::BadParams } else { Status::Ok }
    }

    /// Insert a filler and return separate insertion and invalid parameter flags.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn put_item_in_item(
        &mut self,
        client: usize,
        gem_guid: u32,
        container_guid: u32,
        apply_runeword: bool,
        clear_cursor: bool,
        check_anim_mode: bool,
        recharge: bool,
        ladder: bool,
        open_host: bool,
    ) -> (bool, bool) {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        inventory.send_stackable_usage_packets();
        let Some(gem_index) = inventory.position(gem_guid) else {
            return (false, true);
        };
        if inventory.items[gem_index].mode != mode::CURSOR {
            return (false, true);
        }
        let Some(container_index) = inventory.position(container_guid) else {
            return (false, true);
        };
        if gem_index == container_index {
            return (false, false);
        }
        let gem = &inventory.items[gem_index];
        let container = &inventory.items[container_index];
        // Container must be identified, in Container or Equipment mode (when checked), socketed,
        // have an inventory (`hasinv`), and have a free socket.
        if container.flags & flag::IDENTIFIED == 0 {
            return (false, false);
        }
        if check_anim_mode && !matches!(container.mode, mode::CONTAINER | mode::EQUIPMENT) {
            return (false, false);
        }
        if !is_socketable(tables, gem) || gem.flags & flag::IDENTIFIED == 0 || !can_insert(tables, inventory, container, gem) {
            return (false, false);
        }
        if container.flags & flag::SOCKETED == 0 {
            return (false, false);
        }
        let Some(container_row) = tables.item(container.class_id) else {
            return (false, false);
        };
        if !container_row.has_inv() {
            return (false, false);
        }
        let max_sockets = (container.stat(stat::ITEM_NUMSOCKETS) & 0xFF) as usize;
        let filled = container.socketed.len();
        if filled >= max_sockets {
            return (false, false);
        }
        let gem_apply_type = container_row.gem_apply_type();

        // Remove the filler from the player's cursor / inventory and attach it to the container.
        let mut filler = inventory.items.remove(gem_index);
        if clear_cursor {
            inventory.updates.retain(|&(g, _)| g != gem_guid);
        }
        filler.place_in_socket(filled);
        // Gems and runes use the weapon (0), armor (1) or shield (2) block. Jewels keep their
        // rolled affixes.
        affix::apply_gem_stats(tables, &mut filler, gem_apply_type);

        let container_index = inventory.position(container_guid).expect("container still present");
        let container = &mut inventory.items[container_index];
        container.socketed.push(filler);

        // Check the recipe and ladder restriction before activating a runeword.
        let activate = (!tables.is_native() || inventory.expansion)
            && runeword::calculate_runeword(tables, container).is_some_and(|row| row.craftable(ladder, open_host));
        let mut direct = Vec::new();
        let mut replenish_container = None;
        if activate {
            if roll_runeword(tables, container) {
                replenish_container = Some(container.clone());
                if recharge {
                    recharge_item(container, &mut direct);
                }
            }
        } else if !apply_runeword {
            return (true, false);
        }

        // Request reload and queue the container before its socket fillers (0x9D action 0x13 each).
        // Equipped items keep their disabled flag until equipment requirements are re-evaluated.
        container.flags |= flag::RELOAD;
        if container.mode == mode::EQUIPMENT {
            inventory.validate_skills = true;
        } else {
            container.flags &= !flag::DISABLED;
        }
        inventory.direct.extend(direct);
        inventory.upsert(container_guid, Update::UnitEx(action::UPDATE_STATS));
        if let Some(item) = replenish_container {
            self.refresh_item_replenish(&item, self.current_frame);
        }
        (true, false)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::item::drop::quality;
    use crate::item::equip::{Wearer, check_equip_requirements, required_level};
    use crate::item::ground::LootData;
    use crate::item::pickup::{PAGE_INVENTORY, UNIT_PLAYER};
    use crate::item::stats::player_item_stats;
    use crate::item::tables::item_type;
    use crate::seed::Seed;

    fn installed() -> (Arc<LootData>, crate::character::PreparedCharacterTables) {
        let root = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        let data = Arc::new(LootData::load(&mut archives).unwrap());
        let save_tables = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
        (data, save_tables)
    }

    fn make_item(tables: &ItemTables, guid: u32, code: &[u8; 4], quality: i32, mode: u8, sockets: Option<i32>) -> Item {
        let class_id = tables.class_from_code(u32::from_le_bytes(*code)).expect("item code");
        let row = tables.item(class_id).expect("item row");
        let mut item = Item {
            guid,
            class_id,
            code: row.code(),
            item_type: row.item_type(),
            quality,
            file_index: 0,
            item_level: 50,
            version: 0x65,
            flags: flag::IDENTIFIED | flag::SERVER | sockets.map_or(0, |_| flag::SOCKETED),
            mode,
            page: if mode == mode::CONTAINER { PAGE_INVENTORY } else { PAGE_NONE },
            previous_page: 0,
            body_loc: if mode == mode::EQUIPMENT { 3 } else { 0 },
            pos: (0, 0),
            seed: Seed::from_words(0x1234_5678, 0x9ABC_DEF0),
            item_seed: Seed::from_words(0x2468_ACE0 ^ guid, 0x1357_9BDF),
            init_seed: 0x1234_5678,
            mod_seed: 0x2468_ACE0 ^ guid,
            stats: Default::default(),
            variant: 0,
            prefixes: [0; 3],
            suffixes: [0; 3],
            rare_prefix: 0,
            rare_suffix: 0,
            auto_magic: 0,
            mods: Vec::new(),
            action_stamp: 0,
            unported: Vec::new(),
            socketed: Vec::new(),
            native: None,
            named: Default::default(),
        };
        if tables.is_a(class_id, item_type::ANY_ARMOR) {
            item.set(stat::ARMORCLASS, row.min_ac());
            item.set(stat::MAXDURABILITY, i32::from(row.durability()));
            item.set(stat::DURABILITY, i32::from(row.durability()));
        } else if tables.is_a(class_id, item_type::WEAPON) {
            item.set(stat::MAXDURABILITY, i32::from(row.durability()));
            item.set(stat::DURABILITY, i32::from(row.durability()));
            if row.min_dam() != 0 {
                item.set(stat::MINDAMAGE, i32::from(row.min_dam()));
            }
            if row.max_dam() != 0 {
                item.set(stat::MAXDAMAGE, i32::from(row.max_dam()));
            }
        }
        if let Some(n) = sockets {
            item.set(stat::ITEM_NUMSOCKETS, n);
        }
        item
    }

    fn socket_pkt(gem: u32, target: u32) -> Vec<u8> {
        let mut p = vec![0x28];
        p.extend_from_slice(&gem.to_le_bytes());
        p.extend_from_slice(&target.to_le_bytes());
        p
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn unidentified_weapon_keeps_the_socket_count_with_a_clear_header_flag() {
        use crate::item::serialize::serialize_item;

        let (data, _) = installed();
        let mut sword = make_item(&data.tables, 1, b"crs ", quality::MAGIC, mode::GROUND, Some(2));
        sword.flags &= !flag::IDENTIFIED;
        let socketed = serialize_item(&data.tables, &sword, 0).unwrap();
        assert_eq!(u32::from_le_bytes(socketed[..4].try_into().unwrap()) & flag::SOCKETED, 0);

        sword.flags &= !flag::SOCKETED;
        let plain = serialize_item(&data.tables, &sword, 0).unwrap();
        // The unidentified magic weapon has 125 bits before the 8 + 9 durability bits.
        assert_eq!(plain.len(), 18);
        assert_eq!(socketed.len(), 19);
        assert_eq!(&socketed[..17], &plain[..17]);
        assert_eq!(socketed[17] & 0x3f, plain[17]);
        assert_eq!(u16::from_le_bytes([socketed[17], socketed[18]]) >> 6, 2);
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn socket_cells_follow_insertion_order_on_cursor_and_reload() {
        use d2_items::items::{BodyLoc, ItemAction, ItemLocation, decode_item_packet};
        use d2_save::item_save::read_item_list;

        let (data, save) = installed();
        let mut source = Loot::new(Arc::clone(&data), 1);
        let mut sword = make_item(&data.tables, 100, b"crs ", quality::NORMAL, mode::EQUIPMENT, Some(3));
        sword.place_on_body(4);
        source.inventory(0).items.push(sword);
        for (guid, code) in [(101, b"r01 "), (102, b"r02 "), (103, b"r03 ")] {
            let mut rune = make_item(&data.tables, guid, code, quality::NORMAL, mode::CURSOR, None);
            rune.pos = (6, 2);
            source.inventory(0).items.push(rune);
            assert_eq!(source.socket_item(0, &socket_pkt(guid, 100), true), Status::Ok);
        }
        let check_cells = |packets: Vec<Vec<u8>>| {
            assert_eq!(packets.len(), 4);
            for (x, packet) in (0..).zip(&packets[1..]) {
                let (child, _) = decode_item_packet(packet).unwrap().unwrap();
                assert_eq!(child.action, ItemAction::ItemInSocket);
                assert_eq!(child.item.location, Some(ItemLocation::Stored { body_loc: BodyLoc::None, x, y: 0, page: None }));
            }
        };
        check_cells(source.updated_item_packets(0, 1));
        source.end_frame();
        let canonical = source.carried_item_list(0);
        let saved = read_item_list(&canonical, &mut 0, save.item_save_tables()).unwrap();
        let cells: Vec<_> = saved[0].socketed.iter().map(|f| (f.x, f.y)).collect();
        assert_eq!(cells, [(0, 0), (1, 0), (2, 0)]);

        // Older lists can repeat the first cell or retain unrelated grid coordinates.
        let fillers = &mut source.inventory(0).items[0].socketed;
        fillers[1].pos = (0, 0);
        fillers[2].pos = (7, 3);
        let stale = source.carried_item_list(0);
        let records = read_item_list(&stale, &mut 0, save.item_save_tables()).unwrap();
        let mut loaded = Loot::new(Arc::clone(&data), 2);
        loaded.inventory(0).class_id = Some(0);
        let mut placed = loaded.restore_loaded(0, &records, 0, 1);
        assert!(loaded.prepare_restored_player(0, &mut placed, &records, &stale, false, None));
        check_cells(loaded.updated_item_packets(0, 1));
        check_cells(loaded.all_items_for_observer(0, 1));
        loaded.end_frame();
        assert_eq!(loaded.carried_item_list(0), canonical);
        loaded.inventory(0).items[0].socketed[1].pos = (0, 0);
        assert!(!loaded.restored_items_match(0, &placed, &records, &stale));

        let mut other = Loot::new(data, 3);
        other.load_corpse_items(0, 0, 2, &records, &stale, false).unwrap();
        other.restore_hireling_items(0, 3, &records, Some(false));
        let golem = other.restore_golem_item(&records[0], (0, 0), Some(false)).unwrap();
        let consumed = &other.items.iter().find(|g| g.item.guid == golem).unwrap().item;
        for root in [&other.corpses[0].inventory.items[0], &other.hirelings[0].inventory.items[0], consumed] {
            assert_eq!(root.socketed.iter().map(|f| f.pos).collect::<Vec<_>>(), [(0, 0), (1, 0), (2, 0)]);
        }
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn installed_stealth_runeword_and_gem_apply_types_match_tables() {
        let (data, save_tables) = installed();
        let tables = &data.tables;
        let mut loot = Loot::new(Arc::clone(&data), 0x1111_2222);

        // 2-socket normal Quilted Armor ("qui ") worn on torso (body_loc 3), Tal ("r07 ") + Eth ("r05 ").
        let armor = make_item(tables, 100, b"qui ", quality::NORMAL, mode::EQUIPMENT, Some(2));
        let tal = make_item(tables, 101, b"r07 ", quality::NORMAL, mode::CURSOR, None);
        let eth = make_item(tables, 102, b"r05 ", quality::NORMAL, mode::CONTAINER, None);
        loot.inventory(0).items = vec![armor, tal, eth];

        // First socket: Tal into armor -> no runeword yet, Tal's helm/armor mod (+30 poison res, stat 45).
        assert_eq!(loot.socket_item(0, &socket_pkt(101, 100), true), Status::Ok);
        let inv = loot.inventory(0);
        assert!(inv.hand_item().is_none(), "cursor cleared after socketing");
        let armor = inv.items.iter().find(|i| i.guid == 100).unwrap();
        assert_eq!(armor.socketed.len(), 1);
        assert_eq!(armor.flags & flag::RUNEWORD, 0, "incomplete runeword must not activate");
        let wearer = Wearer { class_id: 1, level: 20, strength: 30, dexterity: 30, weapon_req_percent: 0, expansion: true };
        let stats_after_tal = player_item_stats(tables, &inv.items, None, &wearer);
        // Tal in armor adds 30 poison resistance (stat 45).
        assert_eq!(stats_after_tal.get(&(45 << 16)).copied(), Some(30));
        // Required level rises from 0 (qui) to 17 (Tal).
        assert_eq!(required_level(tables, armor, &armor.socketed, &wearer), 17);

        // Wire packets after first socket: 0x9D action 0x15 (armor) + 0x9D action 0x13 (Tal).
        let pkts = loot.updated_item_packets(0, 1);
        assert_eq!(pkts.len(), 2);
        assert_eq!((pkts[0][0], pkts[0][1]), (0x9D, action::UPDATE_STATS));
        assert_eq!((pkts[1][0], pkts[1][1]), (0x9D, action::ITEM_IN_SOCKET));
        let (decoded_armor, len) = d2_items::items::decode_item_packet(&pkts[0]).unwrap().expect("decode armor 0x9D 0x15");
        assert_eq!(len, pkts[0].len());
        assert_eq!(decoded_armor.item_id, 100);
        assert_eq!(decoded_armor.item.flags.unwrap().0 & flag::RUNEWORD, 0);
        let (decoded_tal, len) = d2_items::items::decode_item_packet(&pkts[1]).unwrap().expect("decode Tal 0x9D 0x13");
        assert_eq!(len, pkts[1].len());
        assert_eq!(decoded_tal.item_id, 101);
        assert_eq!(
            decoded_tal.item.base,
            Some(d2_items::items::ItemBase::Code(d2_items::items::ItemCode(*b"r07 ")))
        );
        loot.end_frame();

        // Put Eth on cursor and socket as the final rune -> activates Stealth (`Runeword130`).
        loot.inventory(0).items.iter_mut().find(|i| i.guid == 102).unwrap().mode = mode::CURSOR;
        assert_eq!(loot.socket_item(0, &socket_pkt(102, 100), true), Status::Ok);
        let inv = loot.inventory(0);
        let armor = inv.items.iter().find(|i| i.guid == 100).unwrap();
        assert_eq!(armor.socketed.len(), 2);
        assert_ne!(armor.flags & flag::RUNEWORD, 0, "Stealth activates on 2nd rune");
        let stealth_row = runeword::calculate_runeword(tables, armor).expect("Stealth row");
        assert_eq!(stealth_row.rune_name, b"Stealth");
        assert!(!stealth_row.server);
        assert_eq!(armor.prefixes[0], stealth_row.string_id);

        // Combine Tal and Eth with Stealth. Expect 6 dexterity, 15 maximum stamina in fixed-point
        // units, 3 magic damage reduction, 15 mana regeneration, 30 poison resistance and 25 each
        // to movement, casting and hit recovery.
        let stats = player_item_stats(tables, &inv.items, None, &wearer);
        assert_eq!(stats.get(&(2 << 16)).copied(), Some(6));
        assert_eq!(stats.get(&(27 << 16)).copied(), Some(15));
        assert_eq!(stats.get(&(35 << 16)).copied(), Some(3));
        assert_eq!(stats.get(&(45 << 16)).copied(), Some(30));
        assert_eq!(stats.get(&(96 << 16)).copied(), Some(25));
        assert_eq!(stats.get(&(99 << 16)).copied(), Some(25));
        assert_eq!(stats.get(&(105 << 16)).copied(), Some(25));

        // Wire packets after Stealth completion: 0x9D 0x15 (armor with runeword) + two 0x9D 0x13 (Tal, Eth).
        let pkts = loot.updated_item_packets(0, 1);
        assert_eq!(pkts.len(), 3);
        assert_eq!((pkts[0][0], pkts[0][1]), (0x9D, action::UPDATE_STATS));
        assert_eq!((pkts[1][0], pkts[1][1]), (0x9D, action::ITEM_IN_SOCKET));
        assert_eq!((pkts[2][0], pkts[2][1]), (0x9D, action::ITEM_IN_SOCKET));
        let (decoded, len) = d2_items::items::decode_item_packet(&pkts[0]).unwrap().expect("decode Stealth 0x9D 0x15");
        assert_eq!(len, pkts[0].len());
        assert_eq!(decoded.item_id, 100);
        assert_ne!(decoded.item.flags.unwrap().0 & flag::RUNEWORD, 0);
        let (decoded_eth, len) = d2_items::items::decode_item_packet(&pkts[2]).unwrap().expect("decode Eth 0x9D 0x13");
        assert_eq!(len, pkts[2].len());
        assert_eq!(decoded_eth.item_id, 102);
        assert_eq!(
            decoded_eth.item.base,
            Some(d2_items::items::ItemBase::Code(d2_items::items::ItemCode(*b"r05 ")))
        );

        // Observer also receives equipped item updates (0x9D 0x15 + two 0x9D 0x13 + 0x47/0x48).
        let obs = loot.observer_packets(0, 1, false);
        assert_eq!(obs.len(), 5);
        assert_eq!((obs[0][0], obs[0][1]), (0x9D, action::UPDATE_STATS));
        assert_eq!((obs[1][0], obs[1][1]), (0x9D, action::ITEM_IN_SOCKET));
        assert_eq!((obs[2][0], obs[2][1]), (0x9D, action::ITEM_IN_SOCKET));
        assert_eq!(obs[3][0], 0x47);
        assert_eq!(obs[4][0], 0x48);

        // Save/decode roundtrip preserves the runeword and its 2 fillers.
        let saved = loot.carried_item_list(0);
        assert_eq!(&saved[..2], b"JM");
        let mut cursor = 0;
        let roundtrip = d2_save::item_save::read_item_list(&saved, &mut cursor, save_tables.item_save_tables()).expect("read saved runeword");
        assert_eq!(roundtrip.len(), 1, "parent item with nested socketed fillers");
        assert_eq!(roundtrip[0].code, *b"qui ");
        assert_ne!(roundtrip[0].flags & flag::RUNEWORD, 0);
        assert_eq!(roundtrip[0].ext.as_ref().unwrap().n_socketed, 2);
        assert_eq!(roundtrip[0].ext.as_ref().unwrap().runeword, Some(u32::from(stealth_row.string_id)));
        assert_eq!(roundtrip[0].socketed.len(), 2);
        assert_eq!(roundtrip[0].socketed[0].mode, d2_items::item_codec::MODE_SOCKETED);
        assert_eq!(roundtrip[0].socketed[0].code, *b"r07 ");
        assert_eq!(roundtrip[0].socketed[1].mode, d2_items::item_codec::MODE_SOCKETED);
        assert_eq!(roundtrip[0].socketed[1].code, *b"r05 ");

        // Further socketing into the full 2/2 armor is refused softly (Status::Ok, filler stays on cursor).
        let extra = make_item(tables, 103, b"r01 ", quality::NORMAL, mode::CURSOR, None);
        loot.inventory(0).items.push(extra);
        assert_eq!(loot.socket_item(0, &socket_pkt(103, 100), true), Status::Ok);
        assert!(loot.inventory(0).hand_item().is_some(), "full sockets keep filler on cursor");
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn enigma_grants_teleport_in_recipe_order_only_on_first_activation() {
        use crate::item::{skill_select::loaded_grant_updates, statlist::{UnitRef, unit_type}, stats::player_graph};
        use d2_save::item_save::read_item_list;

        let (data, save) = installed();
        let tables = &data.tables;
        let mut armor = make_item(tables, 100, b"brs ", quality::NORMAL, mode::EQUIPMENT, Some(3));
        armor.place_on_body(3);
        for (i, code) in [b"r31 ", b"r06 ", b"r30 "].into_iter().enumerate() {
            armor.socketed.push(make_item(tables, 101 + i as u32, code, quality::NORMAL, mode::SOCKETED, None));
        }
        let mut source = Loot::new(Arc::clone(&data), 1);
        source.inventory(0).items.push(armor);
        let mut list = source.carried_item_list(0);
        let wearer = Wearer { class_id: 0, level: 90, strength: 100, dexterity: 50, weapon_req_percent: 0, expansion: true };
        let owner = UnitRef { kind: unit_type::PLAYER, guid: 1, class_id: 0 };
        // The recipe grants all skills before Teleport. On the next join the saved
        // list attaches in key order and Teleport comes first.
        for expected in [3, 1] {
            let records = read_item_list(&list, &mut 0, save.item_save_tables()).unwrap();
            let mut loot = Loot::new(Arc::clone(&data), 2);
            loot.inventory(0).class_id = Some(0);
            let mut restored = loot.restore_loaded(0, &records, 0, 1);
            assert!(loot.prepare_restored_player(0, &mut restored, &records, &list, false, Some(&wearer)));
            let items = &loot.inventory(0).items;
            let (graph, root) = player_graph(tables, items, None, &wearer, owner, &Default::default(), Default::default());
            assert_eq!(loaded_grant_updates(&data.skill_rules, 0, &[], &graph, root, &restored), [(items[0].guid, 54, expected)]);
            loot.end_frame();
            list = loot.carried_item_list(0);
        }
    }

    fn saved_spirit_sword(data: &Arc<LootData>, ladder_excluded: bool) -> Vec<u8> {
        let tables = &data.tables;
        let mut source = Loot::new(Arc::clone(data), 1);
        let mut sword = make_item(tables, 100, b"crs ", quality::NORMAL, mode::EQUIPMENT, Some(4));
        sword.place_on_body(4);
        source.inventory(0).items.push(sword);
        for (index, code) in [b"r07 ", b"r10 ", b"r09 ", b"r11 "].into_iter().enumerate() {
            let guid = 101 + index as u32;
            source.inventory(0).items.push(make_item(tables, guid, code, quality::NORMAL, mode::CURSOR, None));
            assert_eq!(source.socket_item(0, &socket_pkt(guid, 100), ladder_excluded), Status::Ok);
        }
        source.end_frame();
        source.carried_item_list(0)
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn installed_hireling_restore_rechecks_saved_spirit_against_current_recipe() {
        use d2_save::item_save::read_item_list;

        let (mut data, save) = installed();
        let rolled = saved_spirit_sword(&data, false);
        let records = read_item_list(&rolled, &mut 0, save.item_save_tables()).unwrap();
        assert!(records[0].ext.as_ref().unwrap().runeword.is_some());

        // An Iron Wolf keeps an existing roll even outside a Ladder game.
        let mut valid = Loot::new(Arc::clone(&data), 2);
        let worn = valid.restore_hireling_items(0, 3, &records, Some(false));
        let sword = &valid.hireling_items(3)[0];
        assert_eq!(worn, [sword.guid]);
        let recipe = runeword::calculate_runeword(&data.tables, sword).unwrap();
        let index = data.tables.runes.iter().position(|row| row == recipe).unwrap();
        let mut reordered = recipe.clone();
        let mut excluded = recipe.clone();
        valid.end_hireling_frame();
        assert_eq!(valid.hireling_item_list(3), rolled);
        drop(valid);

        // Change only the destination recipe. A different rune order or an
        // excluded base removes the whole item before stats and the next save.
        reordered.runes.swap(0, 1);
        excluded.etypes[0] = item_type::WEAPON as i16;
        for changed in [reordered, excluded] {
            Arc::get_mut(&mut data).unwrap().tables.runes[index] = changed;
            let mut loot = Loot::new(Arc::clone(&data), 3);
            assert!(loot.restore_hireling_items(0, 3, &records, Some(true)).is_empty());
            assert!(loot.hireling_items(3).is_empty());
            let pending = &loot.pending_hireling_inventory(3).unwrap().inventory;
            assert_eq!(pending.updates, [(pending.removed[0].guid, crate::item::pickup::UPDATE_EQUIPPED)]);
            assert_ne!(pending.removed[0].flags & flag::REMOVED, 0);
            assert_eq!(pending.removed[0].socketed.len(), 4);
            loot.end_hireling_frame();
            assert!(loot.hirelings[0].inventory.removed.is_empty());
            assert_eq!(loot.hireling_item_list(3).as_slice(), b"JM\0\0");
            assert!(loot.unported.is_empty());
        }
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn installed_ladder_restore_activates_unsaved_spirit_once() {
        use d2_save::item_save::read_item_list;

        let (data, save) = installed();
        let tables = &data.tables;
        // In a non-Ladder game the runes are saved in order without a roll.
        let original = saved_spirit_sword(&data, true);
        let records = read_item_list(&original, &mut 0, save.item_save_tables()).unwrap();
        assert_eq!(records[0].socketed.len(), 4);
        assert_eq!(records[0].ext.as_ref().unwrap().runeword, None);

        let load = |list: &[u8], ladder: bool, seed: u32| {
            let records = read_item_list(list, &mut 0, save.item_save_tables()).unwrap();
            let mut loot = Loot::new(Arc::clone(&data), seed);
            loot.inventory(0).class_id = Some(0);
            let mut placed = loot.restore_loaded(0, &records, 0, 1);
            assert!(loot.prepare_restored_player(0, &mut placed, &records, list, ladder, None));
            let packets = loot.updated_item_packets(0, 1);
            assert_eq!(packets.len(), 5);
            let (root, _) = d2_items::items::decode_item_packet(&packets[0]).unwrap().unwrap();
            assert_eq!(root.item.flags.unwrap().0 & flag::RUNEWORD, loot.inventory(0).items[0].flags & flag::RUNEWORD);
            loot.end_frame();
            assert!(loot.unported.is_empty());
            loot
        };
        assert_eq!(load(&original, false, 2).carried_item_list(0), original);
        let mut eligible = load(&original, true, 3);
        let sword = &eligible.inventory(0).items[0];
        let recipe = runeword::calculate_runeword(tables, sword).unwrap();
        assert_eq!(recipe.rune_name, b"Spirit");
        assert_eq!(sword.prefixes[0], recipe.string_id);
        let list = affix::find_list(sword, STATE_RUNEWORD, 0x40).unwrap();
        assert_eq!(sword.mods[list].get(127, 0), 2);
        assert!((25..=35).contains(&sword.mods[list].get(105, 0)));
        let rolled = eligible.carried_item_list(0);
        assert_ne!(rolled, original);
        for ladder in [true, false] {
            assert_eq!(load(&rolled, ladder, 4).carried_item_list(0), rolled);
        }

        // Expansion saves can carry the same socket tree on a corpse or pet.
        let mut other = Loot::new(Arc::clone(&data), 6);
        other.load_corpse_items(0, 0, 2, &records, &original, true).unwrap();
        let body = &other.corpses[0].inventory.items[0];
        assert_ne!(body.flags & flag::RUNEWORD, 0);
        assert_ne!(body.flags & flag::DISABLED, 0);
        other.restore_hireling_items(0, 3, &records, Some(true));
        assert_ne!(other.hirelings[0].inventory.items[0].flags & flag::RUNEWORD, 0);
        let golem = other.restore_golem_item(&records[0], (0, 0), Some(true)).unwrap();
        assert_ne!(other.items.iter().find(|g| g.item.guid == golem).unwrap().item.flags & flag::RUNEWORD, 0);

        // A newly eligible recipe cannot excuse an unrelated placement mismatch.
        let mut invalid = Loot::new(Arc::clone(&data), 5);
        let mut placed = invalid.restore_loaded(0, &records, 0, 1);
        invalid.inventory(0).items[0].pos = (0, 0);
        assert!(!invalid.prepare_restored_player(0, &mut placed, &records, &original, true, None));
        assert_eq!(invalid.inventory(0).items[0].flags & flag::RUNEWORD, 0);
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn installed_runeword_gates_quality_types_ladder_gems_jewels_and_reqs() {
        let (data, _) = installed();
        let tables = &data.tables;
        let wearer = Wearer { class_id: 4, level: 99, strength: 200, dexterity: 200, weapon_req_percent: 0, expansion: true };

        // 1. Magic 2-socket armor accepts Tal + Eth without forming Stealth.
        let mut loot = Loot::new(Arc::clone(&data), 0x2222_3333);
        let magic_armor = make_item(tables, 200, b"qui ", quality::MAGIC, mode::CONTAINER, Some(2));
        let tal = make_item(tables, 201, b"r07 ", quality::NORMAL, mode::CURSOR, None);
        let eth = make_item(tables, 202, b"r05 ", quality::NORMAL, mode::CONTAINER, None);
        loot.inventory(0).items = vec![magic_armor, tal, eth];
        assert_eq!(loot.socket_item(0, &socket_pkt(201, 200), false), Status::Ok);
        loot.inventory(0).items.iter_mut().find(|i| i.guid == 202).unwrap().mode = mode::CURSOR;
        assert_eq!(loot.socket_item(0, &socket_pkt(202, 200), false), Status::Ok);
        let magic_armor = loot.inventory(0).items.iter().find(|i| i.guid == 200).unwrap();
        assert_eq!(magic_armor.socketed.len(), 2);
        assert_eq!(magic_armor.flags & flag::RUNEWORD, 0, "magic item never forms runeword");
        // Observers see only the refresh (0x47 and 0x48) when socketing a stored item.
        let obs = loot.observer_packets(0, 1, false);
        assert!(obs.iter().all(|p| p[0] != 0x9C && p[0] != 0x9D));

        // 2. Superior two-socket armor can activate Stealth.
        let mut loot = Loot::new(Arc::clone(&data), 0x3333_4444);
        let sup_armor = make_item(tables, 300, b"qui ", quality::SUPERIOR, mode::CONTAINER, Some(2));
        let tal = make_item(tables, 301, b"r07 ", quality::NORMAL, mode::CURSOR, None);
        let eth = make_item(tables, 302, b"r05 ", quality::NORMAL, mode::CONTAINER, None);
        loot.inventory(0).items = vec![sup_armor, tal, eth];
        assert_eq!(loot.socket_item(0, &socket_pkt(301, 300), true), Status::Ok);
        loot.inventory(0).items.iter_mut().find(|i| i.guid == 302).unwrap().mode = mode::CURSOR;
        assert_eq!(loot.socket_item(0, &socket_pkt(302, 300), true), Status::Ok);
        assert_ne!(loot.inventory(0).items.iter().find(|i| i.guid == 300).unwrap().flags & flag::RUNEWORD, 0);

        // 3. Ladder gate: Spirit (Tal Thul Ort Amn: r07, r10, r09, r11) in 4-socket Crystal Sword ("crs ").
        for ladder_excluded in [true, false] {
            let mut loot = Loot::new(Arc::clone(&data), 0x4444_5555);
            let sword = make_item(tables, 400, b"crs ", quality::NORMAL, mode::CONTAINER, Some(4));
            loot.inventory(0).items = vec![sword];
            for (k, code) in [b"r07 ", b"r10 ", b"r09 ", b"r11 "].iter().enumerate() {
                let g = 401 + k as u32;
                let r = make_item(tables, g, code, quality::NORMAL, mode::CURSOR, None);
                loot.inventory(0).items.push(r);
                assert_eq!(loot.socket_item(0, &socket_pkt(g, 400), ladder_excluded), Status::Ok);
            }
            let sword = loot.inventory(0).items.iter().find(|i| i.guid == 400).unwrap();
            assert_eq!(sword.socketed.len(), 4);
            assert_eq!(
                sword.flags & flag::RUNEWORD != 0,
                !ladder_excluded,
                "Spirit ladder gate (ladder_excluded={ladder_excluded})"
            );
            if !ladder_excluded {
                assert_eq!(runeword::calculate_runeword(tables, sword).unwrap().rune_name, b"Spirit");
                // Spirit grants +2 to all skills (stat 127) and 25-35% FCR (stat 105).
                let rw_list = affix::find_list(sword, STATE_RUNEWORD, 0x40).expect("STATE_runeword list");
                assert_eq!(sword.mods[rw_list].get(127, 0), 2);
                let fcr = sword.mods[rw_list].get(105, 0);
                assert!((25..=35).contains(&fcr), "Spirit FCR {fcr} outside 25..=35");
            }
        }

        // 4. Leaf accepts Tir and Ral in a two-socket short staff and excludes the Eagle Orb.
        for (code, expected_rw) in [(b"sst ", true), (b"ob1 ", false)] {
            let mut loot = Loot::new(Arc::clone(&data), 0x5555_6666);
            let item = make_item(tables, 500, code, quality::NORMAL, mode::CONTAINER, Some(2));
            loot.inventory(0).items = vec![item];
            for (k, rcode) in [b"r03 ", b"r08 "].iter().enumerate() {
                let g = 501 + k as u32;
                loot.inventory(0).items.push(make_item(tables, g, rcode, quality::NORMAL, mode::CURSOR, None));
                assert_eq!(loot.socket_item(0, &socket_pkt(g, 500), true), Status::Ok);
            }
            let item = loot.inventory(0).items.iter().find(|i| i.guid == 500).unwrap();
            assert_eq!(item.flags & flag::RUNEWORD != 0, expected_rw);
        }

        // 5. Gem apply types (gems.txt): Chipped Ruby ("gcr ") in weapon (fire dmg 48/49),
        //    armor (maxhp 7), shield (fireresist 39).
        {
            let mut loot = Loot::new(Arc::clone(&data), 0x6666_7777);
            let mut sword = make_item(tables, 600, b"ssd ", quality::NORMAL, mode::EQUIPMENT, Some(1));
            sword.body_loc = 4;
            let mut armor = make_item(tables, 601, b"qui ", quality::NORMAL, mode::EQUIPMENT, Some(1));
            armor.body_loc = 3;
            let mut shield = make_item(tables, 602, b"buc ", quality::NORMAL, mode::EQUIPMENT, Some(1));
            shield.body_loc = 5;
            loot.inventory(0).items = vec![sword, armor, shield];
            for (target, gem) in [(600u32, 610u32), (601, 611), (602, 612)] {
                loot.inventory(0).items.push(make_item(tables, gem, b"gcr ", quality::NORMAL, mode::CURSOR, None));
                assert_eq!(loot.socket_item(0, &socket_pkt(gem, target), true), Status::Ok);
            }
            let stats = player_item_stats(tables, &loot.inventory(0).items, Some(600), &wearer);
            assert_eq!(stats.get(&(48 << 16)).copied(), Some(3), "chipped ruby weapon min fire dmg");
            assert_eq!(stats.get(&(49 << 16)).copied(), Some(4), "chipped ruby weapon max fire dmg");
            assert_eq!(stats.get(&(7 << 16)).copied(), Some(10 << 8), "chipped ruby armor +10 life");
            assert_eq!(stats.get(&(39 << 16)).copied(), Some(12), "chipped ruby shield +12 fire res");
        }

        // 6. Jewel ("jew "): unidentified jewel refused; identified jewel transfers its own mods.
        {
            let mut loot = Loot::new(Arc::clone(&data), 0x7777_8888);
            let helm = make_item(tables, 700, b"cap ", quality::NORMAL, mode::EQUIPMENT, Some(1));
            let mut unid_jewel = make_item(tables, 701, b"jew ", quality::MAGIC, mode::CURSOR, None);
            unid_jewel.flags &= !flag::IDENTIFIED;
            loot.inventory(0).items = vec![helm, unid_jewel];
            assert_eq!(loot.socket_item(0, &socket_pkt(701, 700), true), Status::Ok);
            assert!(loot.inventory(0).hand_item().is_some(), "unidentified jewel stays on cursor");
            // Identify and attach +15 IAS (stat 93) mod list.
            let jewel = loot.inventory(0).items.iter_mut().find(|i| i.guid == 701).unwrap();
            jewel.flags |= flag::IDENTIFIED;
            jewel.mods.push(affix::ModList { state: 0, flags: 0x40, stats: vec![(93 << 16, 15)] });
            assert_eq!(loot.socket_item(0, &socket_pkt(701, 700), true), Status::Ok);
            assert!(loot.inventory(0).hand_item().is_none());
            let stats = player_item_stats(tables, &loot.inventory(0).items, None, &wearer);
            assert_eq!(stats.get(&(93 << 16)).copied(), Some(15), "jewel IAS reaches player");
        }

        // 7. Hel rune ("r15 ") reduces requirements (-15% in armor/shield, -20% in weapon).
        {
            let mut loot = Loot::new(Arc::clone(&data), 0x8888_9999);
            // Gothic Plate ("gth "): reqstr = 70. With Hel (-15% -> -10 str): effective reqstr = 60.
            let plate = make_item(tables, 800, b"gth ", quality::NORMAL, mode::CONTAINER, Some(1));
            let hel = make_item(tables, 801, b"r15 ", quality::NORMAL, mode::CURSOR, None);
            let low_str = Wearer { class_id: 1, level: 50, strength: 60, dexterity: 50, weapon_req_percent: 0, expansion: true };
            assert!(!check_equip_requirements(tables, &plate, &plate.socketed, &low_str, false));
            loot.inventory(0).items = vec![plate, hel];
            assert_eq!(loot.socket_item(0, &socket_pkt(801, 800), true), Status::Ok);
            let plate = loot.inventory(0).items.iter().find(|i| i.guid == 800).unwrap();
            assert!(check_equip_requirements(tables, plate, &plate.socketed, &low_str, false));
        }

        // 8. Trading blocks insertion. Bad lengths and missing cursor items have distinct errors.
        {
            let mut loot = Loot::new(Arc::clone(&data), 0x9999_AAAA);
            let armor = make_item(tables, 900, b"qui ", quality::NORMAL, mode::CONTAINER, Some(1));
            let gem = make_item(tables, 901, b"gcr ", quality::NORMAL, mode::CURSOR, None);
            loot.inventory(0).items = vec![armor, gem];
            assert_eq!(loot.socket_item(0, &[0x28, 1, 2], true), Status::BadParams);
            assert_eq!(loot.socket_item(0, &socket_pkt(999, 900), true), Status::BadTarget);
            assert_eq!(loot.socket_item(0, &socket_pkt(901, 999), true), Status::BadTarget);
            loot.inventory(0).interact_target = InteractTarget::Player;
            assert_eq!(loot.socket_item(0, &socket_pkt(901, 900), true), Status::Ok);
            assert!(loot.inventory(0).hand_item().is_some(), "trading blocks socketing");
            let _ = UNIT_PLAYER;
        }
    }
}
