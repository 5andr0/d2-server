//! Move a belt item on a successful theft hit. `crate::monster::umod` handles the roll and target
//! checks.

use super::cube::FLAG_MAGICAL;
use super::generate::{flag, mode};
use super::ground::Loot;
use crate::path::CollisionMap;

/// Search all sixteen belt slots.
const BELT_SLOTS: i32 = 0x10;

/// One theft: the belt item consumed and its clone on the ground.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stolen {
    pub(crate) original: u32,
    pub(crate) clone: u32,
    pub(crate) pos: (i32, i32),
    /// Belt removal message for the owner (0x9C).
    pub(crate) packets: Vec<Vec<u8>>,
}

impl Loot {
    /// A busy cursor prevents theft. Otherwise clone the first occupied slot's item, mark the clone
    /// new and drop it near the player. Consume the source and compact its column.
    pub(crate) fn steal_potion_from_belt(&mut self, map: &mut CollisionMap, client: usize, at: (i32, i32), room: Option<u32>, frame: u32) -> Option<Stolen> {
        let inventory = self.inventory(client);
        let index = (0..BELT_SLOTS).find_map(|slot| inventory.items.iter().position(|i| i.mode == mode::BELT && i.pos.0 == slot))?;
        if inventory.hand_item().is_some() {
            return None;
        }
        let source = inventory.items[index].clone();
        inventory.items[index].flags |= FLAG_MAGICAL;
        let mut clone = self.clone_item(&source);
        clone.flags |= flag::NEW;
        let clone_guid = clone.guid;
        let cloned_item = clone.clone();
        // Leave the belt intact if there is no drop spot.
        let pos = self.drop_item_by(map, Some(client), clone, at, room, frame)?;
        self.refresh_item_and_fillers_replenish(&cloned_item, frame);
        let mut packets = Vec::new();
        self.consume_item_and_remove(client, index, &mut packets);
        Some(Stolen { original: source.guid, clone: clone_guid, pos, packets })
    }
}
