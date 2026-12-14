//! Save ground items when rooms unload, prune expired records and restore survivors when rooms
//! reopen.

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::drop::quality;
use super::generate::{self, Item, despawn_frame, flag, mode};
use super::ground::{GroundItem, Loot};
use crate::path::CollisionMap;
use crate::seed::Seed;

/// Item unit type.
const UNIT_ITEM: u8 = 4;
/// Minimum remaining lifetime on restore.
pub(crate) const RESTORE_MIN_LIFETIME_FRAMES: u32 = 15_000;

/// Ground item saved in an unloaded room.
#[derive(Clone, Debug)]
pub(crate) struct InactiveItemRecord {
    pub(crate) item: Item,
    /// Despawn frame at save time. Zero means the item never expires.
    pub(crate) despawn_frame: u32,
    /// Population can allocate the unit before the live collision grid is ready.
    allocated: bool,
    /// Reserved between the monsters and objects of this room.
    room_link: Option<u64>,
}

/// Rebuild a saved item unit on room restoration: draw fresh unit and modifier seeds, update
/// save/server flags, zero compact seeds and reseed extended items from their saved initial seed.
fn reconstruct_unit(item: &mut Item, loot: &mut Loot) {
    let (guid, _unit_seed, item_seed) = loot.create_item_unit();
    item.guid = guid;
    item.item_seed = item_seed;
    item.mod_seed = item.item_seed.low();
    item.previous_page = 0;
    let compact = item.flags & flag::COMPACT != 0
        || loot.data.tables.item(item.class_id).is_some_and(|row| row.compact_save());
    item.flags = (item.flags | flag::SAVED | flag::SERVER) & !(flag::NEW | flag::CRUDE);
    if compact {
        item.flags |= flag::COMPACT;
        item.init_seed = 0;
        item.seed = Seed::from_initial(0);
        item.item_level = 1;
        item.quality = quality::NORMAL;
    } else {
        item.seed = Seed::from_initial(item.init_seed);
    }
}

impl InactiveItemRecord {
    /// Both the periodic sweep and room activation compare signed frame numbers.
    /// Inactive items survive through the deadline itself.
    fn expired(&self, frame: u32) -> bool {
        self.despawn_frame != 0 && frame as i32 > self.despawn_frame as i32
    }

    fn allocate(&mut self, loot: &mut Loot) {
        if self.allocated {
            return;
        }
        let item = &mut self.item;
        reconstruct_unit(item, loot);
        for filler in &mut item.socketed {
            reconstruct_unit(filler, loot);
        }
        self.allocated = true;
    }
}

impl GroundItem {
    /// Forget one viewer so the final room sweep skips items already removed in room order.
    pub(crate) fn clear_room_view(&mut self, client: usize, room: u32) -> Option<Vec<u8>> {
        if self.item.mode != mode::GROUND || self.room != Some(room) {
            return None;
        }
        let at = self.revealed.iter().position(|&c| c == client)?;
        self.revealed.remove(at);
        Some(ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_ITEM, unit_id: self.item.guid }).encode())
    }
}

impl Loot {
    /// Remove the client from each visible item's viewers and send one 0x0A removal per item.
    pub(crate) fn clear_room_items(&mut self, client: usize, room: u32) -> Vec<Vec<u8>> {
        self.items.iter_mut().filter_map(|ground| ground.clear_room_view(client, room)).collect()
    }

    /// Strips a disconnected `client` from every ground item's revealed viewer list.
    pub(crate) fn remove_client_ground_views(&mut self, client: usize) {
        for ground in &mut self.items {
            ground.revealed.retain(|&c| c != client);
        }
    }

    /// Remove the room's ground items from play, calculate despawn frames and prepend records to
    /// the room's list. Return the number saved.
    pub(crate) fn save_inactive_items(&mut self, room: u32, frame: u32) -> usize {
        let mut saved = 0usize;
        // The live room prepends units. Saving from its head and prepending each
        // record leaves the oldest item first for fresh ID allocation on restore.
        for idx in (0..self.items.len()).rev() {
            let matches = self.items[idx].room == Some(room) && self.items[idx].item.mode == mode::GROUND;
            if !matches {
                continue;
            }
            let ground = self.items.remove(idx);
            ground.cancel_replenishment(&mut self.replenish_timers);
            let despawn = despawn_frame(&self.data.tables, &ground.item, frame);
            let record = InactiveItemRecord {
                item: ground.item,
                despawn_frame: despawn,
                allocated: false,
                room_link: None,
            };
            // Prepend so the last item saved restores first.
            self.inactive_items.entry(room).or_default().insert(0, record);
            saved += 1;
        }
        saved
    }

    /// Allocate parents and socket fillers between restored monsters and objects.
    /// Placement waits until population has copied its room grids back to the area.
    pub(crate) fn reserve_inactive_items(&mut self, room: u32, frame: u32) -> bool {
        let Some(mut records) = self.inactive_items.remove(&room) else { return false };
        for record in &mut records {
            if !record.expired(frame) {
                record.allocate(self);
            }
        }
        self.inactive_items.insert(room, records);
        true
    }

    /// Keep the order of the room list even though collision is installed later.
    pub(crate) fn link_inactive_items(&mut self, room: u32, mut linked: impl FnMut(u32, u64)) {
        if let Some(records) = self.inactive_items.get_mut(&room) {
            for record in records.iter_mut().filter(|record| record.allocated) {
                let stamp = *record.room_link.get_or_insert_with(crate::unit_guids::next_room_link);
                linked(record.item.guid, stamp);
            }
        }
    }

    /// Restore unexpired items head first with fresh IDs for parents and fillers. Restore collision
    /// bit 0x200, reveal with 0x9C action 0 and return the new item IDs.
    pub(crate) fn restore_inactive_items(&mut self, map: &mut CollisionMap, room: u32, frame: u32) -> Vec<u32> {
        let Some(records) = self.inactive_items.remove(&room) else {
            return Vec::new();
        };
        let mut restored = Vec::new();
        for mut rec in records {
            if rec.expired(frame) {
                continue;
            }
            rec.allocate(self);
            let mut item = rec.item;
            let guid = item.guid;
            item.mode = mode::GROUND;
            item.page = generate::PAGE_NONE;
            item.body_loc = 0;
            // Grant at least 15,000 more frames to expiring items.
            let floor = frame.wrapping_add(RESTORE_MIN_LIFETIME_FRAMES);
            item.action_stamp = if rec.despawn_frame != 0 && (rec.despawn_frame as i32) < floor as i32 {
                floor
            } else {
                rec.despawn_frame
            };
            // Each recreated unit starts its own timer before socket bonuses are applied.
            let mut socketed = std::mem::take(&mut item.socketed);
            self.refresh_item_replenish(&item, frame);
            for filler in &mut socketed {
                self.refresh_item_replenish(filler, frame);
            }
            item.socketed = socketed;
            let room_link = rec.room_link.unwrap_or_else(crate::unit_guids::next_room_link);
            self.put_on_ground(map, GroundItem {
                item, room: Some(room), room_link, revealed: Vec::new(), refresh: false,
            });
            restored.push(guid);
        }
        restored
    }

    /// Remove records past their nonzero deadlines across all rooms and return the count.
    pub(crate) fn free_unused_inactive_items(&mut self, frame: u32) -> usize {
        let mut pruned = 0usize;
        self.inactive_items.retain(|_, list| {
            let before = list.len();
            list.retain(|rec| !rec.expired(frame));
            pruned += before - list.len();
            !list.is_empty()
        });
        pruned
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::item::drop::quality;
    use crate::item::generate::{create_item_instance, drop_context, stat};
    use crate::item::ground::LootData;

    fn installed_loot() -> Loot {
        let dir = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&dir, true).expect("open archives");
        let data = Arc::new(LootData::load(&mut archives).expect("load loot data"));
        Loot::new(data, 0x1234)
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn classic_arrow_stacks_survive_restoration_at_expiry_pickup_and_save() {
        use crate::item::drop_spot::{ITEM_COLLISION, open_area};
        use crate::item::pickup::Status;
        use crate::item::pickup_tests::picker;

        let data = installed_loot().data;
        let class = data.tables.class_from_code(u32::from_le_bytes(*b"aqv ")).unwrap();
        let arrows = data.tables.item(class).unwrap();
        assert!(arrows.stackable());
        assert_eq!(arrows.max_stack(), 350);
        let mut player = picker();
        player.expansion = false;
        let fresh_map = || open_area(1, (90, 90), 40);
        let collision = |map: &CollisionMap| map.cell_mask_or_blocked(Some(1), 101, 100, ITEM_COLLISION);

        // A legal quiver can cross the eight-bit boundary.
        for quantity in [255, 256, 300] {
            let mut loot = Loot::new(data.clone(), 0x1234);
            let mut map = fresh_map();
            let old = loot.place(&mut map, *b"aqv ", (101, 100), 1, false, None).unwrap();
            loot.items[0].item.set(stat::QUANTITY, quantity);
            assert_eq!(loot.save_inactive_items(1, 1000), 1);
            assert!(loot.items.is_empty());
            let saved = &loot.inactive_items[&1][0];
            assert_eq!(saved.item.stat(stat::QUANTITY), quantity);
            assert_eq!(saved.despawn_frame, 16_000);
            assert_eq!(loot.free_unused_inactive_items(16_000), 0);

            map = fresh_map();
            assert_eq!(collision(&map), 0);
            let restored = loot.restore_inactive_items(&mut map, 1, 16_000);
            let &[guid] = restored.as_slice() else { panic!("expected one restored quiver") };
            assert_ne!(guid, old);
            let item = &loot.items[loot.find(guid).unwrap()].item;
            assert_eq!(item.action_stamp, 31_000);
            assert_eq!(item.stat(stat::QUANTITY), quantity);
            assert_eq!(collision(&map), ITEM_COLLISION);

            assert_eq!(loot.interact(&mut map, 0, &player, 4, guid, false, &|_, _, _| false), Status::Ok);
            assert!(loot.items.is_empty());
            assert_eq!(collision(&map), 0);
            let [carried] = loot.inventory(0).items.as_slice() else { panic!("expected one carried quiver") };
            assert_eq!((carried.guid, carried.class_id, carried.stat(stat::QUANTITY)), (guid, class, quantity));

            let list = loot.carried_item_list(0);
            let mut pos = 0;
            let records = d2_save::item_save::read_item_list(&list, &mut pos, data.item_save.as_ref().unwrap()).unwrap();
            assert_eq!(pos, list.len());
            let [record] = records.as_slice() else { panic!("expected one saved quiver") };
            assert_eq!(record.ext.as_ref().unwrap().quantity.map(|n| n as i32), Some(quantity));
        }
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn restored_ground_items_restart_replenishment_at_the_inactive_deadline() {
        use crate::item::affix::ModList;
        use crate::item::drop_spot::{ITEM_COLLISION, open_area};
        use crate::item::item_save_replenish_tests::make_item;
        use crate::item::replenish::{STAT_REPLENISH_DURABILITY, STAT_REPLENISH_QUANTITY};
        use crate::item::serialize::action;

        let data = installed_loot().data;
        for (code, rate, stat) in [
            (b"qui ", STAT_REPLENISH_DURABILITY, stat::DURABILITY),
            (b"jav ", STAT_REPLENISH_QUANTITY, stat::QUANTITY),
        ] {
            let mut loot = Loot::new(data.clone(), 0x1234);
            let fresh_map = || open_area(1, (0, 0), 40);
            let mut map = fresh_map();
            let mut item = make_item(&data.tables, 300, code, mode::CURSOR, generate::PAGE_NONE, 0);
            item.quality = quality::RARE;
            item.rare_prefix = 17;
            item.set(stat, 12);
            let mut list = ModList { flags: 0x40, ..Default::default() };
            list.add(rate, 0, 10);
            item.mods.push(list);
            let identity = |item: &Item| (item.class_id, item.quality, item.init_seed, item.item_level, item.version, item.rare_prefix);
            let expected = identity(&item);
            let reveal = |loot: &mut Loot| {
                let packets = loot.init_packets(0, &[1]);
                let [packet] = packets.as_slice() else { panic!("expected one ground item") };
                let ServerMessage::ItemWorld(world) = ServerMessage::decode(packet).unwrap() else { panic!("expected a ground reveal") };
                (world.item_id, world.action)
            };
            loot.refresh_item_replenish(&item, 2850);
            loot.drop_item_at(&mut map, None, item, (1, (20, 20)), 2850);
            assert_eq!(loot.replenish_timers[&300], 3101);
            assert_eq!(loot.items[0].item.action_stamp, 47_850);
            assert_eq!(identity(&loot.items[0].item), expected);
            assert_eq!(reveal(&mut loot), (300, action::DROPPED_TO_GROUND));

            // Retirement replaces the drop deadline and discards the old unit's timer.
            assert_eq!(loot.save_inactive_items(1, 3000), 1);
            assert!(loot.replenish_timers.is_empty());
            assert_eq!(loot.inactive_items[&1][0].despawn_frame, 48_000);
            assert_eq!(loot.free_unused_inactive_items(48_000), 0);
            map = fresh_map();
            let restored = loot.restore_inactive_items(&mut map, 1, 48_000);
            let &[guid] = restored.as_slice() else { panic!("expected one surviving item") };
            assert_ne!(guid, 300);
            assert_eq!(identity(&loot.items[0].item), expected);
            assert_eq!(loot.items[0].item.action_stamp, 63_000);
            assert_eq!(reveal(&mut loot), (guid, action::ADD_TO_GROUND));
            assert_eq!(loot.replenish_timers[&guid], 48_251);
            assert!(loot.tick_replenish(48_250).is_empty());
            assert_eq!(loot.items[0].item.stat(stat), 12);
            assert!(loot.tick_replenish(48_251).is_empty());
            assert_eq!(loot.items[0].item.stat(stat), 13);
            assert_eq!(loot.replenish_timers[&guid], 48_502);

            loot.free_unused_items(&mut map, 63_000);
            assert!(loot.items.is_empty() && loot.replenish_timers.is_empty());
            assert_eq!(map.cell_mask_or_blocked(Some(1), 20, 20, ITEM_COLLISION), 0);
            assert_eq!(loot.deleted, [(Some(1), UNIT_ITEM, guid)]);
        }
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn inactive_items_save_restore_expiry_clamp_and_socketed_fillers_follow_the_rules() {
        let mut loot = installed_loot();
        let room = 42u32;
        let fresh_map = || crate::item::drop_spot::open_area(room as usize, (90, 190), 40);
        let mut map = fresh_map();

        // 1. Place a socketed weapon, magic cap, rare ring, gold piles on either side of 10,000, a
        // chipped ruby and a quest item.
        let hax_guid = loot.place(&mut map, *b"hax ", (100, 200), room, true, None).unwrap();
        // Attach a chipped ruby (`gcv `) as a socketed filler on the hand axe.
        let gem_class = loot.data.tables.class_from_code(u32::from_le_bytes(*b"gcv ")).unwrap();
        let gem_ctx = drop_context(gem_class, quality::NORMAL, -1, 0, -1, 1, (0, 0), true, 0);
        let tables = Arc::clone(&loot.data);
        let gem = {
            let (g, s, is) = loot.create_item_unit();
            let mut it = create_item_instance(&tables.tables, &mut loot, &gem_ctx).unwrap();
            it.guid = g;
            it.seed = s;
            it.item_seed = is;
            it
        };
        let old_gem_guid = gem.guid;
        {
            let axe_idx = loot.find(hax_guid).unwrap();
            let axe = &mut loot.items[axe_idx].item;
            axe.flags |= flag::SOCKETED;
            axe.set(stat::ITEM_NUMSOCKETS, 1);
            axe.set(stat::DURABILITY, 17);
            axe.socketed.push(gem);
        }

        let small_gold = loot.place(&mut map, *b"gld ", (101, 200), room, true, Some(500)).unwrap();
        let big_gold = loot.place(&mut map, *b"gld ", (102, 200), room, true, Some(25_000)).unwrap();
        let gem_ground = loot.place(&mut map, *b"gcv ", (103, 200), room, true, None).unwrap();
        let quest_item = loot.place(&mut map, *b"hdm ", (104, 200), room, true, None).unwrap(); // Horadric Malus (quest=1)
        let magic_cap = loot.place(&mut map, *b"cap ", (105, 200), room, true, None).unwrap();
        let magic_idx = loot.find(magic_cap).unwrap();
        loot.items[magic_idx].item.quality = quality::MAGIC;
        let rare_cap = loot.place(&mut map, *b"cap ", (106, 200), room, true, None).unwrap();
        let rare_idx = loot.find(rare_cap).unwrap();
        loot.items[rare_idx].item.quality = quality::RARE;

        // Mark client 0 as having seen all items in `room`, then hide room (`0x0A`).
        let packets = loot.init_packets(0, &[room]);
        assert!(packets.len() >= 7);
        let removed = loot.clear_room_items(0, room);
        assert_eq!(removed.len(), 7);
        assert!(removed.iter().all(|p| p.len() == 6 && p[0] == 0x0A && p[1] == UNIT_ITEM));

        // 2. Save room items at frame 1000.
        let saved = loot.save_inactive_items(room, 1000);
        assert_eq!(saved, 7);
        assert!(loot.items.is_empty(), "active room items freed after save");

        // The two head insertions preserve placement order in the inactive list.
        let recs = &loot.inactive_items[&room];
        assert_eq!(recs.len(), 7);
        assert_eq!(recs.iter().map(|r| (r.item.guid, r.despawn_frame)).collect::<Vec<_>>(), [
            (hax_guid, 1000 + 15_000),
            (small_gold, 1000 + 15_000),
            (big_gold, 1000 + 45_000),
            (gem_ground, 1000 + 30_000),
            (quest_item, 0),
            (magic_cap, 1000 + 30_000),
            (rare_cap, 1000 + 45_000),
        ]);

        // 3. Restore at frame 11_000 (before any expiry): all 7 restore with fresh GUIDs,
        //    and those whose despawn < 11_000 + 15_000 = 26_000 are clamped to 26_000.
        // The freed room's collision grid comes back empty (`init_new_rooms`).
        map = fresh_map();
        let restored = loot.restore_inactive_items(&mut map, room, 11_000);
        assert_eq!(restored.len(), 7);
        assert_eq!(restored.iter().map(|&id| loot.items[loot.find(id).unwrap()].item.pos.0).collect::<Vec<_>>(), [100, 101, 102, 103, 104, 105, 106]);
        for x in 100..=106 {
            assert_eq!(map.cell_mask_or_blocked(Some(room as usize), x, 200, 0xFFFF), 0x200, "restored item at ({x}, 200) blocks its cell");
        }
        assert!(!loot.inactive_items.contains_key(&room));

        // Verify socketed hand axe preserved durability, socketed gem, pos, fresh GUIDs, clamped despawn.
        let restored_axe = loot
            .items
            .iter()
            .find(|g| g.item.pos == (100, 200))
            .expect("restored hand axe");
        assert_ne!(restored_axe.item.guid, hax_guid, "new live GUID allocated on restore");
        assert_eq!(restored_axe.item.stat(stat::DURABILITY), 17);
        assert_eq!(restored_axe.item.socketed.len(), 1);
        assert_ne!(restored_axe.item.socketed[0].guid, old_gem_guid, "socketed filler gets fresh GUID");
        assert_eq!(restored_axe.item.action_stamp, 11_000 + 15_000, "clamped to frame + 15000");
        assert!(!restored_axe.refresh, "restored ground item sends 0x9C action 0, not drop action 2");

        // Rare cap had despawn 46_000 >= 26_000 -> keeps 46_000.
        let restored_rare = loot.items.iter().find(|g| g.item.pos == (106, 200)).unwrap();
        assert_eq!(restored_rare.item.action_stamp, 1000 + 45_000);
        // Quest item keeps action_stamp 0.
        let restored_quest = loot.items.iter().find(|g| g.item.pos == (104, 200)).unwrap();
        assert_eq!(restored_quest.item.action_stamp, 0);

        // 4. Re-save at frame 20_000, then advance to frame 40_000 (normal/small gold expired at 35_000,
        //    magic/gem still valid until 50_000, rare/big gold until 65_000, quest never expires).
        assert_eq!(loot.save_inactive_items(room, 20_000), 7);
        let pruned = loot.free_unused_inactive_items(40_000);
        assert_eq!(pruned, 2, "normal axe and small gold pruned after +15000");
        // Restore at frame 55_000 (magic cap and gem expired at 50_000; rare, big gold, quest survive).
        map = fresh_map();
        let survivors = loot.restore_inactive_items(&mut map, room, 55_000);
        assert_eq!(map.cell_mask_or_blocked(Some(room as usize), 100, 200, 0xFFFF), 0, "a pruned item leaves no stamp");
        assert_eq!(survivors.len(), 3, "rare cap, big gold (>10k), and quest item survive");
        assert_eq!(survivors.iter().map(|&id| loot.items[loot.find(id).unwrap()].item.pos).collect::<Vec<_>>(), [(102, 200), (104, 200), (106, 200)]);
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn restored_ground_items_rebuild_compact_and_extended_seeds_flags_and_body_loc() {
        use crate::item::drop_spot::open_area;
        use crate::item::serialize::action;

        let mut loot = installed_loot();
        let tables = Arc::clone(&loot.data);
        let room = 7u32;
        let fresh_map = || open_area(room as usize, (90, 90), 40);
        let mut map = fresh_map();

        // Register a classic player so a cursor drop keeps its body slot while live on the ground.
        loot.inventory(0).native = false;

        // 1. Compact ground item (gold): verify compact_save, non-default pre-save seed/level/flags.
        let gold_guid = loot.place(&mut map, *b"gld ", (100, 100), room, true, Some(500)).unwrap();
        {
            let gold_idx = loot.find(gold_guid).unwrap();
            let gold = &mut loot.items[gold_idx].item;
            assert!(tables.tables.item(gold.class_id).unwrap().compact_save());
            gold.init_seed = 0x55AA_1234;
            gold.seed = Seed::from_words(0x1111_2222, 0x3333_4444);
            gold.item_level = 25;
            gold.flags |= flag::NEW | flag::CRUDE;
        }

        // 2. Classic cursor-dropped non-compact weapon with stale body_loc and two socketed fillers:
        //    a non-compact jewel (`jew `) and a compact chipped ruby (`gcv `).
        let hax_class = tables.tables.class_from_code(u32::from_le_bytes(*b"hax ")).unwrap();
        assert!(!tables.tables.item(hax_class).unwrap().compact_save());
        let hax_ctx = drop_context(hax_class, quality::NORMAL, -1, 0, -1, 12, (101, 100), true, 0);
        let mut weapon = create_item_instance(&tables.tables, &mut loot, &hax_ctx).unwrap();
        weapon.mode = mode::CURSOR;
        weapon.page = generate::PAGE_NONE;
        weapon.previous_page = 4;
        weapon.body_loc = 4;
        weapon.flags |= flag::SOCKETED | flag::NEW | flag::CRUDE;
        weapon.set(stat::ITEM_NUMSOCKETS, 2);
        let weapon_init_seed = 0xCAFE_BABE;
        weapon.init_seed = weapon_init_seed;
        weapon.seed = Seed::from_words(0xDEAD_BEEF, 0x1357_9BDF);

        let jew_class = tables.tables.class_from_code(u32::from_le_bytes(*b"jew ")).unwrap();
        assert!(!tables.tables.item(jew_class).unwrap().compact_save());
        let jew_ctx = drop_context(jew_class, quality::MAGIC, -1, 0, -1, 12, (0, 0), true, 0);
        let mut jewel = create_item_instance(&tables.tables, &mut loot, &jew_ctx).unwrap();
        jewel.place_in_socket(0);
        let jewel_init_seed = 0x0BAD_F00D;
        jewel.init_seed = jewel_init_seed;
        jewel.seed = Seed::from_words(0x2222_3333, 0x4444_5555);
        jewel.flags |= flag::NEW | flag::CRUDE;
        let old_jewel_guid = jewel.guid;

        let gem_class = tables.tables.class_from_code(u32::from_le_bytes(*b"gcv ")).unwrap();
        assert!(tables.tables.item(gem_class).unwrap().compact_save());
        let gem_ctx = drop_context(gem_class, quality::NORMAL, -1, 0, -1, 19, (0, 0), true, 0);
        let mut gem = create_item_instance(&tables.tables, &mut loot, &gem_ctx).unwrap();
        gem.place_in_socket(1);
        gem.init_seed = 0x7788_99AA;
        gem.seed = Seed::from_words(0x6666_7777, 0x8888_9999);
        gem.item_level = 19;
        gem.flags |= flag::NEW | flag::CRUDE;
        let old_gem_guid = gem.guid;

        weapon.socketed.push(jewel);
        weapon.socketed.push(gem);
        let old_weapon_guid = weapon.guid;

        loot.drop_item_at(&mut map, Some(0), weapon, (room, (101, 100)), 500);
        assert_eq!(loot.items[loot.find(old_weapon_guid).unwrap()].item.body_loc, 4);

        // Retire at frame 1_000 (despawn_frame = 16_000 for both normal weapon and small gold).
        assert_eq!(loot.save_inactive_items(room, 1_000), 2);
        assert!(loot.items.is_empty());

        // Restore at frame 10_000: despawn 16_000 clamps to 10_000 + 15_000 = 25_000.
        let mut stream = loot.rng.game();
        let (_gold_unit, gold_mod) = (stream.fork(), stream.fork());
        let (_weapon_unit, weapon_mod) = (stream.fork(), stream.fork());
        let (_jewel_unit, jewel_mod) = (stream.fork(), stream.fork());
        let (_gem_unit, gem_mod) = (stream.fork(), stream.fork());

        map = fresh_map();
        let restored = loot.restore_inactive_items(&mut map, room, 10_000);
        let &[new_gold_guid, new_weapon_guid] = restored.as_slice() else {
            panic!("expected two restored ground items");
        };
        assert_ne!(new_gold_guid, gold_guid);
        assert_ne!(new_weapon_guid, old_weapon_guid);
        assert_eq!(loot.rng.game(), stream);

        let gold = &loot.items[loot.find(new_gold_guid).unwrap()].item;
        assert_eq!(gold.body_loc, 0);
        assert_eq!(gold.previous_page, 0);
        assert_eq!(gold.init_seed, 0);
        assert_eq!(gold.seed, Seed::from_initial(0));
        assert_eq!(gold.item_seed, gold_mod);
        assert_eq!(gold.mod_seed, gold_mod.low());
        assert_eq!(gold.item_level, 1);
        assert_eq!(gold.quality, quality::NORMAL);
        assert_eq!(gold.flags & (flag::SAVED | flag::COMPACT | flag::SERVER), flag::SAVED | flag::COMPACT | flag::SERVER);
        assert_eq!(gold.flags & (flag::NEW | flag::CRUDE), 0);
        assert_eq!(gold.action_stamp, 25_000);

        let weapon = &loot.items[loot.find(new_weapon_guid).unwrap()].item;
        assert_eq!(weapon.body_loc, 0);
        assert_eq!(weapon.previous_page, 0);
        assert_eq!(weapon.init_seed, weapon_init_seed);
        assert_eq!(weapon.seed, Seed::from_initial(weapon_init_seed));
        assert_eq!(weapon.item_seed, weapon_mod);
        assert_eq!(weapon.mod_seed, weapon_mod.low());
        assert_eq!(weapon.flags & (flag::SAVED | flag::SERVER), flag::SAVED | flag::SERVER);
        assert_eq!(weapon.flags & (flag::NEW | flag::CRUDE | flag::COMPACT), 0);
        assert_eq!(weapon.action_stamp, 25_000);

        assert_eq!(weapon.socketed.len(), 2);
        let restored_jewel = &weapon.socketed[0];
        assert_ne!(restored_jewel.guid, old_jewel_guid);
        assert_eq!(restored_jewel.init_seed, jewel_init_seed);
        assert_eq!(restored_jewel.seed, Seed::from_initial(jewel_init_seed));
        assert_eq!(restored_jewel.item_seed, jewel_mod);
        assert_eq!(restored_jewel.mod_seed, jewel_mod.low());
        assert_eq!(restored_jewel.flags & (flag::SAVED | flag::SERVER), flag::SAVED | flag::SERVER);
        assert_eq!(restored_jewel.flags & (flag::NEW | flag::CRUDE | flag::COMPACT), 0);

        let restored_gem = &weapon.socketed[1];
        assert_ne!(restored_gem.guid, old_gem_guid);
        assert_eq!(restored_gem.init_seed, 0);
        assert_eq!(restored_gem.seed, Seed::from_initial(0));
        assert_eq!(restored_gem.item_seed, gem_mod);
        assert_eq!(restored_gem.mod_seed, gem_mod.low());
        assert_eq!(restored_gem.item_level, 1);
        assert_eq!(restored_gem.quality, quality::NORMAL);
        assert_eq!(restored_gem.flags & (flag::SAVED | flag::COMPACT | flag::SERVER), flag::SAVED | flag::COMPACT | flag::SERVER);
        assert_eq!(restored_gem.flags & (flag::NEW | flag::CRUDE), 0);

        // Re-entry frame reveals both ground items with 0x9C action 0 (ADD_TO_GROUND), followed by
        // 0x9D packets for the weapon's two socketed fillers.
        let packets = loot.init_packets(0, &[room]);
        let world_reveals: Vec<_> = packets
            .iter()
            .filter_map(|p| match ServerMessage::decode(p).unwrap() {
                ServerMessage::ItemWorld(w) => Some((w.item_id, w.action)),
                _ => None,
            })
            .collect();
        assert_eq!(world_reveals, [(new_weapon_guid, action::ADD_TO_GROUND), (new_gold_guid, action::ADD_TO_GROUND)]);
        let filler_packets = packets.iter().filter(|p| p[0] == 0x9D).count();
        assert_eq!(filler_packets, 2);
    }
}
