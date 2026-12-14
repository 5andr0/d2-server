//! Turn room population gold into ground items without consuming more game draws. Population
//! already allocated the seeds, ID and collision cell. Roll the amount on the unit seed and quality
//! on the modifier seed, then clear the new flag.
//!
//! Pickup and room unloading release collision immediately so another drop can reuse the cell in
//! the same frame.

use std::sync::Arc;

use super::drop::quality;
use super::generate::{self, GenContext, Item, ItemUnits, flag};
use super::ground::{GroundItem, Loot};
use super::tables::ItemTables;
use crate::preset_resources::act1_town::moor_border::room_population::PlaceholderGold;
use crate::seed::Seed;

/// Gold base item code.
pub(crate) const GOLD_CODE: [u8; 4] = *b"gld ";

/// One population stamp of a ground item on the area map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ItemStamp {
    pub(crate) guid: u32,
    /// Global room id.
    pub(crate) room: u32,
    pub(crate) pos: (i32, i32),
    /// The placeholder object that created the pile.
    pub(crate) object: u32,
}

/// Reuse the seeds and ID from room population.
pub struct PresetUnit(Option<(u32, Seed, Seed)>);

impl ItemUnits for PresetUnit {
    fn create_item_unit(&mut self) -> (u32, Seed, Seed) {
        self.0.take().expect("ItemCreateItemInstance creates one unit")
    }
}

/// Create a ground pile with the population inputs and clear its new flag.
pub(crate) fn placeholder_gold_item(tables: &ItemTables, pile: &PlaceholderGold, expansion: bool, difficulty: u8) -> Option<Item> {
    let class_id = tables.class_from_code(u32::from_le_bytes(GOLD_CODE))?;
    let ctx = GenContext {
        class_id,
        quality: quality::INVALID,
        file_index: 0,
        flags: 0,
        item_level: pile.item_level,
        pos: (pile.position[0], pile.position[1]),
        item_format: if expansion { 0x65 } else { 2 },
        expansion,
        difficulty,
        closed_non_ladder: false,
        // No source unit.
        source_class: None,
        source_is_player: false,
    };
    let unit = (pile.guid as u32, Seed::from_words(pile.seed.0, pile.seed.1), Seed::from_words(pile.item_seed.0, pile.item_seed.1));
    let mut item = generate::create_item_instance(tables, &mut PresetUnit(Some(unit)), &ctx)?;
    item.flags &= !flag::NEW;
    Some(item)
}

impl Loot {
    /// The pile as a ground item of global room `room`, with its population stamp. Returns the
    /// item GUID.
    pub(crate) fn adopt_placeholder_gold(&mut self, pile: &PlaceholderGold, room: u32, room_link: u64, expansion: bool, difficulty: u8) -> Option<u32> {
        let data = Arc::clone(&self.data);
        let Some(item) = placeholder_gold_item(&data.tables, pile, expansion, difficulty) else {
            self.unported.push((pile.guid as u32, "placeholder gold without a gold base"));
            return None;
        };
        for step in &item.unported {
            self.unported.push((item.guid, step));
        }
        let guid = item.guid;
        let pos = item.pos;
        self.items.push(GroundItem { item, room: Some(room), room_link, revealed: Vec::new(), refresh: false });
        self.stamps.push(ItemStamp { guid, room, pos, object: pile.object as u32 });
        Some(guid)
    }

    /// The ground piles placeholder object `object` created, newest first (the order of its
    /// room's unit list after the object).
    pub(crate) fn placeholder_items_of(&self, object: u32) -> Vec<usize> {
        self.stamps
            .iter()
            .rev()
            .filter(|stamp| stamp.object == object)
            .filter_map(|stamp| self.find(stamp.guid))
            .filter(|&index| self.items[index].item.mode == generate::mode::GROUND)
            .collect()
    }

    /// The ground piles of every placeholder object, newest first.
    pub(crate) fn unlinked_placeholder_items(&self) -> Vec<usize> {
        self.stamps
            .iter()
            .rev()
            .filter_map(|stamp| self.find(stamp.guid))
            .filter(|&index| self.items[index].item.mode == generate::mode::GROUND && self.items[index].revealed.is_empty())
            .filter(|&index| !self.settled.contains(&self.items[index].item.guid) && !self.linked.contains(&self.items[index].item.guid))
            .collect()
    }

    /// Send the linked item's initialization through the update list. Room reveal skips it until
    /// [`Self::settle_links`] records recipients.
    pub(crate) fn link(&mut self, index: usize) -> Vec<Vec<u8>> {
        let packets = self.item_packets(index);
        self.linked.push(self.items[index].item.guid);
        packets
    }

    /// Mark clients with the item's room in view as having seen it.
    pub(crate) fn settle_links(&mut self, clients_of: impl Fn(u32) -> Vec<usize>) {
        for guid in std::mem::take(&mut self.linked) {
            let Some(index) = self.find(guid) else { continue };
            let Some(room) = self.items[index].room else { continue };
            for client in clients_of(room) {
                if !self.items[index].revealed.contains(&client) {
                    self.items[index].revealed.push(client);
                }
            }
        }
    }

    /// The stamps whose item is no longer on the ground where it was placed, removed from the
    /// list: `(global room, position)`.
    pub(crate) fn release_stamps(&mut self) -> Vec<(u32, (i32, i32))> {
        let items = &self.items;
        let mut released = Vec::new();
        self.stamps.retain(|stamp| {
            let held = items
                .iter()
                .any(|g| g.item.guid == stamp.guid && g.item.mode == generate::mode::GROUND && g.item.pos == stamp.pos && g.room == Some(stamp.room));
            if !held {
                released.push((stamp.room, stamp.pos));
            }
            held
        });
        released
    }
}

impl crate::monster::live::State {
    /// Record update recipients before removing population records for departed piles. Collision
    /// was already cleared on pickup.
    pub(crate) fn settle_room_gold(&mut self, game: &crate::egress::frame::Game) {
        let Some(loot) = self.loot.as_mut() else { return };
        loot.settle_links(|room| crate::world::room_gold::clients_of(game, room));
        loot.release_stamps();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::generate::{mode, stat};
    use crate::item::tables::item_type;
    use crate::item::ground::LootData;
    use crate::item::serialize::{self, action};

    fn loot() -> Loot {
        let path = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
        let mut archives = crate::data_source::DataSource::open_legacy(&path, true).unwrap();
        Loot::new(Arc::new(LootData::load(&mut archives).unwrap()), 1)
    }

    fn pile(guid: i32, seed: (u32, u32), item_level: i32, position: [i32; 2]) -> PlaceholderGold {
        // Roll gold as level plus the unit seed draw modulo five times the level.
        let mut unit = Seed::from_words(seed.0, seed.1);
        let gold = (unit.draw_below(item_level * 5) as i32) + item_level;
        PlaceholderGold { guid, object: 70, room: 3, position, seed, item_seed: (0x1357_9bdf, 0x2468_ace0), item_level, gold }
    }

    /// Check pile identity, position and amount without advancing the game stream. Verify initial
    /// and later reveals and collision release on pickup.
    #[test]
    #[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
    fn placeholder_piles_become_ground_gold_without_new_draws() {
        let mut loot = loot();
        let rng_before = format!("{:?}", loot.rng);
        let mut failures = Vec::new();
        // Stony Field (MonLvl 4 -> item level 3) .. Tamoe (MonLvl 6 -> 5), and the minimum level 1.
        for (n, level) in [1, 3, 4, 5].into_iter().enumerate() {
            for k in 0..64u32 {
                let p = pile(100 + (n as i32) * 64 + k as i32, (0x2a6f_1d35 ^ k.wrapping_mul(0x9e37_79b9), 0x5e3b_9c41 + k), level, [5000 + k as i32, 6000]);
                let guid = loot.adopt_placeholder_gold(&p, 40, 1, true, 0).expect("gold item");
                let item = &loot.items[loot.find(guid).unwrap()].item;
                if item.guid != p.guid as u32 || item.pos != (p.position[0], p.position[1]) || item.stat(stat::GOLD) != p.gold {
                    failures.push(format!("level {level} pile {k}: item {:?} gold {} want {:?}", (item.guid, item.pos), item.stat(stat::GOLD), p));
                }
                if !(level..6 * level).contains(&item.stat(stat::GOLD)) {
                    failures.push(format!("level {level} pile {k}: gold {} out of [lvl, 6 lvl)", item.stat(stat::GOLD)));
                }
                if item.flags & flag::NEW != 0 || item.mode != mode::GROUND || item.item_type != item_type::GOLD || item.code != u32::from_le_bytes(GOLD_CODE) {
                    failures.push(format!("level {level} pile {k}: flags {:#x} mode {} type {}", item.flags, item.mode, item.item_type));
                }
            }
        }
        assert_eq!(format!("{:?}", loot.rng), rng_before, "the loot stream draws nothing");
        assert!(failures.is_empty(), "{failures:#?}");

        // New this frame: action 0 to a client of room 40; after the frame end, action 3.
        let fresh = loot.init_packets(0, &[40]);
        assert_eq!(fresh.len(), 256);
        assert!(fresh.iter().all(|p| p[0] == 0x9C && p[1] == action::ADD_TO_GROUND));
        // Room updates prepend new items.
        let guids: Vec<u32> = fresh.iter().map(|p| u32::from_le_bytes(p[4..8].try_into().unwrap())).collect();
        assert!(guids.windows(2).all(|w| w[0] > w[1]), "{guids:?}");
        // Omit the new flag (0x2000) from serialized flags.
        let item = &loot.items[0].item;
        let bytes = serialize::item_packet(&loot.data.tables, item, action::ADD_TO_GROUND, 0).unwrap();
        assert_eq!(bytes, fresh[255]);
        loot.clear_update_data();
        let later = loot.init_packets(1, &[40]);
        assert!(later.iter().all(|p| p[0] == 0x9C && p[1] == action::ON_GROUND), "SendDropItemPacket after the frame end");
        assert_eq!(later[255][2..], bytes[2..], "the same item bytes");

        // Placeholder object 70's piles, newest first.
        assert_eq!(loot.placeholder_items_of(70).first(), Some(&255));
        assert!(loot.release_stamps().is_empty());
        let taken = loot.take_from_ground(&mut crate::path::CollisionMap::default(), 10);
        assert_eq!(taken.guid, 110);
        assert_eq!(loot.release_stamps(), vec![(40, (5010, 6000))]);
        assert_eq!(loot.stamps.len(), 255);
    }

    /// Fill the player's gold limit and drop the excess. Pickup releases the placeholder cell and
    /// the overflow pile has no population stamp.
    #[test]
    #[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
    fn placeholder_pile_pickup_respects_the_carry_limit_and_releases_its_stamp() {
        use crate::item::pickup::{NO_PARTY, Picker, Status};
        let mut loot = loot();
        let p = pile(900, (0x0bad_f00d, 0x3141_5926), 5, [100, 101]);
        let guid = loot.adopt_placeholder_gold(&p, 7, 1, true, 0).unwrap();
        let gold = loot.items[loot.find(guid).unwrap()].item.stat(stat::GOLD);
        assert!(gold >= 5, "{gold}");
        loot.inventory(0).gold = 10_000 - 3;
        let picker = Picker {
            guid: 1,
            pos: (100, 100),
            room: Some(7),
            level: 1,
            class_id: 4,
            expansion: true,
            strength: 30,
            dexterity: 20,
            weapon_req_percent: 0,
            quest_record: vec![0; 41],
            world_busy: false,
            alive: true,
            party_id: NO_PARTY,
            party: Vec::new(),
        };
        let mut map = crate::item::drop_spot::open_area(7, (0, 0), 1000);
        assert_eq!(loot.interact(&mut map, 0, &picker, 4, guid, false, &|_, _, _| false), Status::Ok);
        assert_eq!(loot.inventory(0).gold, 10_000);
        assert_eq!(loot.inventory(0).sound, Some(0x17));
        assert!(loot.find(guid).is_none());
        let rest: Vec<_> = loot.items.iter().filter(|g| g.item.stat(stat::GOLD) > 0).collect();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].item.stat(stat::GOLD), gold - 3);
        // The overflow pile's first candidate: the picker's (x+2, y+3).
        assert_eq!(rest[0].item.pos, (102, 103));
        assert!(rest[0].refresh);
        assert_eq!(loot.release_stamps(), vec![(7, (100, 101))]);
        assert!(loot.stamps.is_empty());
    }
}
