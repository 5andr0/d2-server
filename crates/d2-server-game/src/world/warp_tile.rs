//! Interact with stairs, caves and entrances through type-5 warp tiles. Approach distant warps
//! before resolving the linked room. A successful move lands on a free cell and walks toward the
//! exit offset.

#![cfg_attr(not(test), allow(dead_code))]

use std::io;

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use crate::{
    monster::live::SpawnSpec,
    path::{CollisionMap, unit_distance},
};

use super::{
    free_coords,
    generated::World,
    portal::PLAYER_SIZE,
};

/// Warp tile unit type.
pub(crate) const UNIT_WARP: u8 = 5;
/// Maximum interaction range in subtiles.
pub(crate) const WARP_INTERACT_MAX_DIST: i32 = 0x32;
/// Maximum distance for immediate travel.
pub(crate) const WARP_ADJACENT_DIST: i32 = 4;
/// Collision mask for a free landing cell.
pub(crate) const WARP_FREE_MASK: u16 = 0x1c09;
/// Warp tiles have zero width for distance checks.
pub(crate) const WARP_UNIT_SIZE: i32 = 0;

/// A live entrance or stairway.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct WorldWarp {
    pub(crate) guid: u32,
    pub(crate) room: usize,
    /// Warp class from the level warp table.
    pub(crate) class: i32,
    /// Fixed world subtile coordinates.
    pub(crate) position: [i32; 2],
    /// Room insertion order at creation.
    pub(crate) room_link: u64,
}

impl WorldWarp {
    /// Announce a warp with packet 0x09.
    pub(crate) fn init_packet(&self) -> Vec<u8> {
        ServerMessage::AssignWarp(s2c::AssignWarp {
            unit_type: UNIT_WARP,
            unit_id: self.guid,
            class_id: self.class as u8,
            x: self.position[0] as u16,
            y: self.position[1] as u16,
        })
        .encode()
    }

    /// Remove a warp from the client's view (0x0A).
    pub(crate) fn remove_packet(guid: u32) -> Vec<u8> {
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: UNIT_WARP,
            unit_id: guid,
        })
        .encode()
    }
}

/// Result of the warp interaction distance check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WarpInteract {
    /// Ignore targets beyond 0x32 subtiles.
    TooFar,
    /// Walk closer when the distance exceeds four subtiles but remains in range.
    Walk { target: [i32; 2] },
    /// Take the stairs immediately within four subtiles.
    TakeStairs,
}

/// Choose between ignoring, approaching and taking the warp.
pub(crate) fn check_warp_distance(player_at: [i32; 2], warp_at: [i32; 2]) -> WarpInteract {
    let dist = unit_distance(
        player_at.map(|v| v as u16),
        PLAYER_SIZE,
        warp_at.map(|v| v as u16),
        WARP_UNIT_SIZE,
    );
    if dist > WARP_INTERACT_MAX_DIST {
        WarpInteract::TooFar
    } else if dist > WARP_ADJACENT_DIST {
        WarpInteract::Walk { target: warp_at }
    } else {
        WarpInteract::TakeStairs
    }
}

/// Resolved destination and free landing cell.
#[derive(Clone, Debug)]
pub(crate) struct StairsLanding {
    pub(crate) room: usize,
    /// Free landing subtile near the destination warp.
    pub(crate) point: [i32; 2],
    /// Exit walk offsets from the destination warp row.
    pub(crate) exit_walk: [i32; 2],
    pub(crate) source_level: i32,
    pub(crate) dest_level: i32,
    pub(crate) dest_warp_class: i32,
    /// Monsters spawned while initializing the destination room.
    pub(crate) spawns: Vec<SpawnSpec>,
}

/// Resolve the destination room and return warp class from the source room's visible links.
pub(crate) fn resolve_warp_destination(
    world: &World<'_>,
    src_room: usize,
    warp_class: i32,
) -> Option<(usize, i32)> {
    let src_entry = world.rooms.get(src_room)?;
    let src_level_id = src_entry.level;
    let (src_vis, src_warp) = world.level_vis_warp(src_level_id)?;

    // Find the active Vis slot on `src_room` matching `warp_class`.
    let src_slot = (0..8).find(|&slot| {
        src_entry.flags & (0x10 << slot) != 0
            && src_warp[slot] == warp_class
            && src_vis[slot] != 0
    })?;
    let dst_level_id = src_vis[src_slot];
    let (dst_vis, dst_warp) = world.level_vis_warp(dst_level_id)?;

    // Match repeated level links by occurrence number in the two visibility lists.
    let src_occ = (0..src_slot).filter(|&i| src_vis[i] == dst_level_id).count();
    let find_dst_room = |dst_slot: usize| -> Option<(usize, i32)> {
        let mask = 0x10u32 << dst_slot;
        let dst_room = world
            .rooms
            .iter()
            .enumerate()
            .find(|(_, r)| r.level == dst_level_id && (r.flags & mask) != 0)
            .map(|(idx, _)| idx)?;
        let dst_warp_id = dst_warp[dst_slot];
        (dst_warp_id != -1).then_some((dst_room, dst_warp_id))
    };

    let mut dst_occ = 0usize;
    for dst_slot in 0..8 {
        if dst_vis[dst_slot] == src_level_id {
            if dst_occ == src_occ {
                if let Some(found) = find_dst_room(dst_slot) {
                    return Some(found);
                }
                break;
            }
            dst_occ += 1;
        }
    }

    // Fall back to the first matching room in the destination list.
    for dst_slot in 0..8 {
        if dst_vis[dst_slot] == src_level_id
            && let Some(found) = find_dst_room(dst_slot)
        {
            return Some(found);
        }
    }
    None
}

/// Quest gates apply to Duriel's Lair, Durance 1, Ancients' Way, Worldstone Keep 1 and the
/// Worldstone Chamber.
pub(crate) fn is_special_level_gate(dest_level: i32) -> bool {
    matches!(dest_level, 0x49 | 0x64 | 0x76 | 0x80 | 0x84)
}

/// Return true when a quest prevents this transition.
pub(crate) fn stairs_quest_gate_blocked(
    quests: &crate::quest::Quests,
    unit_level: Option<i32>,
    source_level: i32,
    dest_level: i32,
) -> bool {
    is_special_level_gate(dest_level)
        && crate::quest::hooks::special_level_condition(quests, unit_level, source_level, dest_level) != 0
}

/// Outcome of [`take_stairs_with_quests`].
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Debug)]
pub(crate) enum StairsOutcome {
    /// Warp GUID missing, unlinked, or no collision-free landing coordinate near the exit warp.
    Missing,
    /// Quest progress blocks relocation.
    Blocked {
        #[allow(dead_code)]
        spawns: Vec<SpawnSpec>,
    },
    /// Ready to relocate the player.
    Landed(StairsLanding),
}

/// Resolve the linked destination and populate it on demand to create the return warp. Search its
/// room and neighbors for a free landing and optionally check quest access.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn take_stairs_with_quests(
    world: &mut World<'_>,
    map: &mut CollisionMap,
    warp_guid: u32,
    unit_size: i32,
    quests: Option<&crate::quest::Quests>,
    unit_level: Option<i32>,
) -> io::Result<StairsOutcome> {
    let Some(src_warp) = world.warp(warp_guid) else {
        return Ok(StairsOutcome::Missing);
    };
    let source_level = world.rooms[src_warp.room].level;
    let Some((dst_room, dst_warp_class)) =
        resolve_warp_destination(world, src_warp.room, src_warp.class)
    else {
        return Ok(StairsOutcome::Missing);
    };

    // Allocate the destination if it has no live room.
    world.init_room_ex(map, dst_room)?;
    // Populate the destination's preset warps.
    let spawns = if !world.populated[dst_room] {
        world.set_some_room_flags(map, dst_room)?
    } else {
        Vec::new()
    };

    // Find the destination warp with the matching class.
    let Some(dst_warp) = world
        .warps
        .iter()
        .copied()
        .find(|w| w.room == dst_room && w.class == dst_warp_class)
    else {
        return Ok(StairsOutcome::Missing);
    };

    let mut point = dst_warp.position;
    let Some(free_room) = free_coords::with_neighbour_rooms(
        map,
        Some(dst_room),
        &mut point,
        unit_size,
        WARP_FREE_MASK,
        true,
    ) else {
        return Ok(StairsOutcome::Missing);
    };

    let dest_level = world.rooms[free_room].level;
    if let Some(quests) = quests
        && stairs_quest_gate_blocked(quests, unit_level, source_level, dest_level)
    {
        return Ok(StairsOutcome::Blocked { spawns });
    }

    let exit_walk = world.warp_exit_walk(dst_room, dst_warp_class);
    Ok(StairsOutcome::Landed(StairsLanding {
        room: free_room,
        point,
        exit_walk,
        source_level,
        dest_level,
        dest_warp_class: dst_warp_class,
        spawns,
    }))
}

/// Convenience wrapper for [`take_stairs_with_quests`] without quest-gate evaluation.
pub(crate) fn take_stairs(
    world: &mut World<'_>,
    map: &mut CollisionMap,
    warp_guid: u32,
    unit_size: i32,
) -> io::Result<Option<StairsLanding>> {
    match take_stairs_with_quests(world, map, warp_guid, unit_size, None, None)? {
        StairsOutcome::Landed(landing) => Ok(Some(landing)),
        StairsOutcome::Missing | StairsOutcome::Blocked { .. } => Ok(None),
    }
}

