//! Gold piles join the live loot and room lists during object initialization, before the object
//! itself. Both lists prepend, so reveals and updates send the object first and its piles newest
//! first. Newly linked piles use 0x9C action 0 for ground placement.

use crate::egress::frame::{self, Game, STATE_IN_GAME, STATE_JOINING};

use super::generated::{PopulationLink, World};
use crate::monster::live::Area;

/// The clients whose room or adjacent rooms hold global room `room` (the recipients of the
/// room's update list, and of `reveal_rooms`).
pub(crate) fn clients_of(game: &Game, room: u32) -> Vec<usize> {
    (0..game.clients.len())
        .filter(|&index| {
            let client = &game.clients[index];
            (client.connection_state == STATE_JOINING || client.connection_state == STATE_IN_GAME)
                && (client.room == Some(room) || client.adjacent_rooms.contains(&room))
        })
        .collect()
}

/// Adopts the population's pending gold piles into the area's loot.
pub(crate) fn adopt_piles(world: &mut World<'_>, area: &mut Area) {
    let piles = std::mem::take(&mut world.population.placeholder_gold);
    if piles.is_empty() {
        return;
    }
    let (expansion, difficulty) = (area.st.rules.expansion, area.st.rules.difficulty);
    let Some(loot) = area.st.loot.as_mut() else {
        // No loot tables: the piles stay virtual (their population stamp remains).
        return;
    };
    for pile in &piles {
        let room = world.global_room(pile.room) as u32;
        // The initializer places its piles consecutively just before the object.
        // Keep that position even if the free cell was in a neighbouring room.
        let link = world.object(pile.object as u32).map_or_else(crate::unit_guids::next_room_link, |object| object.room_link);
        loot.adopt_placeholder_gold(pile, room, link, expansion, difficulty);
    }
}

/// Link each object's piles before the object, then any remaining piles from other population
/// passes. Only occupied rooms need updates. Other piles wait for a reveal (action 3 after frame
/// end). Return update counts before each link and before the trailing piles to interleave units in
/// creation order.
pub(crate) fn link_objects_with_gold(world: &mut World<'_>, area: &mut Area, game: &mut Game, links: &[PopulationLink]) -> Vec<usize> {
    adopt_piles(world, area);
    let mut marks = Vec::with_capacity(links.len() + 1);
    for &link in links {
        marks.push(game.object_updates.len());
        match link {
            PopulationLink::Object(guid) => {
                link_piles(world, area, game, Some(guid));
                super::host::link_objects(world, game, &[guid]);
            }
            PopulationLink::Warp(guid) => {
                if let Some(warp) = world.warp(guid) {
                    frame::link_object(game, world.global_room(warp.room) as u32, vec![warp.init_packet()]);
                }
            }
        }
    }
    marks.push(game.object_updates.len());
    link_piles(world, area, game, None);
    marks
}

/// Links the unlinked, unrevealed new piles of object `object` (all objects for `None`), oldest
/// first so that the update list's newest-first order sends them newest first.
fn link_piles(world: &World<'_>, area: &mut Area, game: &mut Game, object: Option<u32>) {
    let Some(loot) = area.st.loot.as_mut() else { return };
    let mut indices: Vec<usize> = match object {
        Some(object) => loot.placeholder_items_of(object),
        None => loot.unlinked_placeholder_items(),
    };
    indices.reverse();
    for index in indices {
        let Some(room) = loot.items[index].room else { continue };
        // Linked once: the update list reaches every client of the room this frame.
        let guid = loot.items[index].item.guid;
        if loot.settled.contains(&guid) || loot.linked.contains(&guid) || !loot.items[index].revealed.is_empty() {
            continue;
        }
        let Some(local) = (room as usize).checked_sub(world.room_base).filter(|&local| local < world.clients.len()) else { continue };
        if world.clients[local] == 0 {
            continue;
        }
        let packets = loot.link(index);
        frame::link_object(game, room, packets);
    }
}
