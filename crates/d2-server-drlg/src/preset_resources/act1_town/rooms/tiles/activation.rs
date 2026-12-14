use crate::preset_resources::act1_town::moor_border::room_tiles::{NearRoom, OtherLevelLinks};
use crate::shared::Shared;

use super::{
    LinkedTileCollisionUpdate, MapLinkNode, RealizedRoomTiles, RoomCollisionGrid,
    RoomTileActivation, RoomTileProjects, SHADOW, SameLevelNearRooms, Seed, TownRooms,
    apply_tile_flags, collision_mask, contains_padded, invalid_data, io, unsupported,
};

// Tile orientation transitions use a row stride of seven.
const TYPE_MAPPING: [i32; 20] = [
    -1, 0, 1, 2, -1, 3, 4, 5, -2, -2, -1, -1, -1, -2, -1, -1, -1, -1, -1, -1,
];
const TYPE_TRANSITION: [i32; 43] = [
    0, 1, 3, 3, 4, 1, 3, 1, 1, 2, 3, 4, 3, 2, 2, 3, 3, 3, 4, 3, 3, 3, 1, 3, 3, 4, 5, 6, 1, 3, 2, 3,
    4, 3, 6, 2, 1, 2, 3, 4, 1, 2, 7,
];

#[derive(Clone)]
pub(super) struct ActivatedRoom {
    tiles: RealizedRoomTiles,
    seed: Seed,
}

impl<'a> RoomTileActivation<'a> {
    pub fn new(town: impl Into<Shared<'a, TownRooms>>, projects: impl Into<Shared<'a, RoomTileProjects>>) -> Self {
        let town: Shared<'a, TownRooms> = town.into();
        Self {
            realized: vec![None; town.rooms.len()],
            town,
            projects: projects.into(),
            collision_updates: Vec::new(),
        }
    }

    /// The caller supplies the room order. An already initialized room consumes no RNG.
    pub(crate) fn activate(&mut self, room_index: usize) -> io::Result<()> {
        let existing = self.realized.get(room_index).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Act I activation room index is outside the plan",
            )
        })?;
        if existing.is_some() {
            return Ok(());
        }

        let near = self.town.same_level_near_rooms(room_index)?;
        self.activate_near(room_index, &near)
    }

    /// Activate with pending Vis links to another level. The caller must check
    /// [`RealizedRoomTiles::linked_positions`] afterward to confirm that no realized cross-level
    /// tile could have matched a local link.
    pub fn activate_beside(&mut self, room_index: usize) -> io::Result<()> {
        if self.realized.get(room_index).is_some_and(Option::is_some) {
            return Ok(());
        }
        let mut near = self.town.same_level_near_rooms(room_index)?;
        near.cross_level_vis_mask = 0;
        self.activate_near(room_index, &near)
    }

    /// Activate with a combined neighbor list. Search both levels in the supplied order, using
    /// `other` to find and update tiles on the other level.
    pub fn activate_with(
        &mut self,
        room_index: usize,
        combined: &[NearRoom],
        other: &mut dyn OtherLevelLinks,
    ) -> io::Result<()> {
        if self.realized.get(room_index).is_some_and(Option::is_some) {
            return Ok(());
        }
        let mut near = self.town.same_level_near_rooms(room_index)?;
        let mut own: Vec<usize> = combined.iter().filter_map(|entry| match entry {
            NearRoom::Own(index) => Some(*index),
            NearRoom::Other(_) => None,
        }).collect();
        let mut level = near.room_indices.clone();
        own.sort_unstable();
        level.sort_unstable();
        if own != level {
            return Err(invalid_data("Act I combined near list differs from the town near rooms"));
        }
        near.cross_level_vis_mask = 0;
        self.activate_inner(room_index, &near, Some((combined, other)))
    }

    pub(super) fn activate_near(
        &mut self,
        room_index: usize,
        near: &SameLevelNearRooms,
    ) -> io::Result<()> {
        self.activate_inner(room_index, near, None)
    }

    fn activate_inner(
        &mut self,
        room_index: usize,
        near: &SameLevelNearRooms,
        cross: Option<(&[NearRoom], &mut dyn OtherLevelLinks)>,
    ) -> io::Result<()> {
        let origin = self.town.rooms[room_index].origin;
        // Reborrow for the step's lifetime (the trait object bound shortens with it).
        let cross = match cross {
            Some((combined, other)) => Some((combined, &mut *other as &mut dyn OtherLevelLinks)),
            None => None,
        };
        let mut step = ActivationStep {
            prior: &self.realized,
            changed: Vec::new(),
            collision_updates: Vec::new(),
            cross,
            origin,
        };
        let tiles = self.town.realize_room_tiles_with_activation(
            &self.projects,
            room_index,
            near,
            Some(&mut step),
        )?;
        // Only `allocate_room_seed` draws the active seed, once at allocation.
        let seed = tiles.post_tile_seed.clone();

        // Publish the current room and its neighbor edits together. Refusals leave
        // existing link chains, streams, and pending collision requests untouched.
        let ActivationStep {
            changed,
            collision_updates,
            ..
        } = step;
        for (index, room) in changed {
            self.realized[index] = Some(room);
        }
        self.collision_updates.extend(collision_updates);
        self.realized[room_index] = Some(ActivatedRoom { tiles, seed });
        Ok(())
    }

    pub(super) fn into_room(mut self, index: usize) -> Option<(RealizedRoomTiles, Seed)> {
        self.realized
            .get_mut(index)?
            .take()
            .map(|room| (room.tiles, room.seed))
    }

    pub fn room(&self, room_index: usize) -> Option<&RealizedRoomTiles> {
        self.realized
            .get(room_index)?
            .as_ref()
            .map(|room| &room.tiles)
    }

    /// Draw the active seed pair (draw, 666) from the current room stream. Neighbor merges may have
    /// advanced it since tile creation. Rooms without tiles receive no seed.
    pub fn allocate_room_seed(&mut self, room_index: usize) -> Option<Seed> {
        let room = self.realized.get_mut(room_index)?.as_mut()?;
        room.tiles
            .has_active_room()
            .then(|| Seed::from_words(room.seed.draw(), 666))
    }

    /// Release tiles, links and the room stream. The next allocation rebuilds them from the saved
    /// seed.
    pub fn free_room(&mut self, room_index: usize) {
        if let Some(slot) = self.realized.get_mut(room_index) {
            *slot = None;
        }
    }

    pub(crate) fn room_seed(&self, room_index: usize) -> Option<&Seed> {
        self.realized
            .get(room_index)?
            .as_ref()
            .map(|room| &room.seed)
    }

    /// Search the town owner's links for another level. A matching tile uses the owner's stream and
    /// town projects for replacement.
    pub fn merge_from_other_level(
        &mut self,
        owner: usize,
        world: [i32; 2],
        grid_flags: u32,
        orientation: i32,
    ) -> io::Result<bool> {
        if self.realized.get(owner).is_none_or(Option::is_none) {
            return Ok(false);
        }
        let mut step = ActivationStep {
            prior: &self.realized,
            changed: Vec::new(),
            collision_updates: Vec::new(),
            cross: None,
            origin: [0, 0],
        };
        let found = step.merge(&[owner], usize::MAX, &self.projects, world, grid_flags, orientation)?;
        let ActivationStep {
            changed,
            collision_updates,
            ..
        } = step;
        for (index, room) in changed {
            self.realized[index] = Some(room);
        }
        self.collision_updates.extend(collision_updates);
        Ok(found)
    }

    /// Collision changes since the last call for owners with active rooms.
    pub fn take_collision_updates(&mut self) -> Vec<LinkedTileCollisionUpdate> {
        std::mem::take(&mut self.collision_updates)
    }

    /// Descriptor byte replacements in activation order.
    pub(crate) fn collision_updates(&self) -> &[LinkedTileCollisionUpdate] {
        &self.collision_updates
    }

    /// Fresh allocation sees the current linked tiles from already active near rooms.
    pub(crate) fn compose_same_level_collision(
        &self,
        room_index: usize,
    ) -> io::Result<RoomCollisionGrid> {
        let near = self.town.same_level_near_rooms(room_index)?;
        self.town
            .stamp_room_collision(room_index, &near, |index| Ok(self.room(index)))
    }

    /// Stamp floors, walls and roofs from currently allocated neighbors, including this room. Later
    /// allocations do not restamp this grid.
    pub fn compose_allocated_collision(
        &self,
        room_index: usize,
        allocated: impl Fn(usize) -> bool,
    ) -> io::Result<RoomCollisionGrid> {
        let near = self.town.same_level_near_rooms(room_index)?;
        self.town.stamp_room_collision(room_index, &near, |index| {
            Ok(self.room(index).filter(|_| index == room_index || allocated(index)))
        })
    }
}

pub(super) struct ActivationStep<'a> {
    prior: &'a [Option<ActivatedRoom>],
    /// Copy on the first write to an already-realized neighbor.
    changed: Vec<(usize, ActivatedRoom)>,
    collision_updates: Vec<LinkedTileCollisionUpdate>,
    /// The combined near order and the other level's tile search, for a room beside it.
    cross: Option<(&'a [NearRoom], &'a mut dyn OtherLevelLinks)>,
    /// The current room's tile origin.
    origin: [i32; 2],
}

impl ActivationStep<'_> {
    fn room(&self, index: usize) -> Option<&ActivatedRoom> {
        self.changed
            .iter()
            .find_map(|(id, room)| (*id == index).then_some(room))
            .or(self.prior[index].as_ref())
    }

    fn edit_room(&mut self, index: usize) -> &mut ActivatedRoom {
        let slot = if let Some(slot) = self.changed.iter().position(|(id, _)| *id == index) {
            slot
        } else {
            let room = self.prior[index]
                .as_ref()
                .expect("map-link lookup found an initialized room");
            self.changed.push((index, room.clone()));
            self.changed.len() - 1
        };
        &mut self.changed[slot].1
    }

    pub(super) fn merge(
        &mut self,
        owners: &[usize],
        current: usize,
        projects: &RoomTileProjects,
        world: [i32; 2],
        grid_flags: u32,
        orientation: i32,
    ) -> io::Result<bool> {
        let floor = orientation == 0;
        let found = if let Some((combined, other)) = self.cross.as_mut() {
            // Search both levels in combined neighbor order.
            let mut found = None;
            for &entry in combined.iter() {
                match entry {
                    NearRoom::Own(index) => {
                        if index == current {
                            continue;
                        }
                        // `self.room` by fields: `cross` is borrowed mutably.
                        let hit = self
                            .changed
                            .iter()
                            .find_map(|(id, room)| (*id == index).then_some(room))
                            .or(self.prior[index].as_ref())
                            .and_then(|owner| find_map_link(&owner.tiles, floor, world, grid_flags));
                        if let Some((link_index, node)) = hit {
                            found = Some((index, link_index, node));
                            break;
                        }
                    }
                    NearRoom::Other(owner) => {
                        if other.update_or_find(owner, self.origin, world, grid_flags, orientation)? {
                            return Ok(true);
                        }
                    }
                }
            }
            found
        } else {
            owners
                .iter()
                .copied()
                .filter(|&index| index != current)
                .find_map(|index| {
                    let owner = self.room(index)?;
                    let (link_index, node) = find_map_link(&owner.tiles, floor, world, grid_flags)?;
                    Some((index, link_index, node))
                })
        };
        let Some((owner_index, link_index, node)) = found else {
            return Ok(false);
        };
        let owner = self.room(owner_index).expect("map-link lookup found an initialized room");

        let existing = owner.tiles.tile(node.tile);
        let Some(target) = transition(
            existing.orientation,
            orientation,
            node.flags,
            grid_flags,
            world,
            self.origin,
            owner.tiles.origin,
        )? else {
            // It was found, so the current room must not add another tile or draw.
            return Ok(true);
        };

        let old_descriptor = existing.descriptor;
        let old_record = projects.record(old_descriptor);
        let replace_blank =
            existing.orientation == 0 && old_record.main == 30 && old_record.sub == 0;
        let mut seed = owner.seed.clone();
        let (descriptor, record) = if target != existing.orientation || replace_blank {
            // Replacement draws from the owning neighbor's stream.
            projects.pick(target, grid_flags, &mut seed)?
        } else {
            (old_descriptor, old_record)
        };
        let flags = apply_tile_flags(node.flags, grid_flags, target, record.flags);
        let collision_update =
            if owner.tiles.has_active_room() && !projects.same_record(old_descriptor, descriptor) {
                Some(LinkedTileCollisionUpdate {
                    tile_owner: owner_index,
                    world_tile: world,
                    removed_masks: existing.subtile_masks,
                    added_masks: record.collision,
                })
            } else {
                None
            };

        let owner = self.edit_room(owner_index);
        owner.seed = seed;
        owner.tiles.map_links.group_mut(floor)[link_index].flags = flags;
        let tile = owner.tiles.tile_mut(node.tile);
        tile.orientation = target;
        tile.descriptor = descriptor;
        tile.subtile_masks = record.collision;
        tile.whole_tile_mask = collision_mask(flags);
        if let Some(update) = collision_update {
            self.collision_updates.push(update);
        }
        Ok(true)
    }
}

fn find_map_link(
    owner: &RealizedRoomTiles,
    floor: bool,
    world: [i32; 2],
    grid_flags: u32,
) -> Option<(usize, MapLinkNode)> {
    if !contains_padded(owner.origin, owner.size, world) {
        return None;
    }
    let layer = (grid_flags >> 18) & 3;
    owner
        .map_links
        .group(floor)
        .iter()
        .copied()
        .enumerate()
        .rev()
        .find(|&(_, node)| {
            let tile = owner.tile(node.tile);
            tile.world_tile == world
                && tile.orientation != 4
                && (tile.orientation == 13 || grid_flags & SHADOW == 0)
                && (node.flags & 0x1c000 == 0 || ((node.flags >> 14) & 7) - 1 == layer)
        })
}

/// Resolve an incoming orientation against the existing tile and shared room edges.
fn transition(
    existing: i32,
    incoming: i32,
    flags: u32,
    grid_flags: u32,
    world: [i32; 2],
    incoming_origin: [i32; 2],
    owner_origin: [i32; 2],
) -> io::Result<Option<i32>> {
    let &mapped = TYPE_MAPPING.get(incoming as usize).ok_or_else(|| {
        unsupported(format!(
            "Act I shared tile has unsupported incoming orientation {incoming}"
        ))
    })?;
    if flags & 1 != 0 {
        return Ok(None);
    }

    let mut target = incoming;
    if grid_flags & 0x80 == 0 {
        let mut apply = false;
        if matches!(incoming, 8 | 9) {
            apply = world[0] == incoming_origin[0] || world[1] == incoming_origin[1];
        } else if matches!(existing, 8 | 9)
            && (world[0] == owner_origin[0] || world[1] == owner_origin[1])
        {
            return Ok(None);
        }
        if !apply {
            if mapped < 0 || existing > 7 {
                if mapped != -1 {
                    return Ok(None);
                }
            } else {
                target = TYPE_TRANSITION[mapped as usize * 7 + existing as usize];
            }
        }
    }
    if (existing == 3) != (target == 3) {
        return Err(unsupported(
            "Act I tile transition into or out of a type-3 wall pair",
        ));
    }
    Ok(Some(target))
}
