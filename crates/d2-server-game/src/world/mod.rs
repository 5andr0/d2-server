//! Room activation, population and client visibility for the Rogue Encampment and generated Blood
//! Moor, served over TCP by [`host::serve_world`].

pub(crate) mod activation;
#[path = "../quest/act45_live.rs"]
pub(crate) mod act45_live;
#[cfg(test)]
mod act2_tests;
#[cfg(test)]
mod act3_tests;
#[cfg(test)]
pub(crate) mod act45_tests;
#[cfg(test)]
mod act5_maze_tests;
#[cfg(test)]
mod difficulty_tests;
#[cfg(test)]
mod act45_quest_tests;
#[cfg(test)]
mod super_unique_restore_tests;
#[cfg(test)]
mod maze_tests;
#[cfg(test)]
mod maze_warp_tests;
#[cfg(test)]
mod cairn_missile_tests;
#[cfg(test)]
mod tristram_route_tests;
pub(crate) use crate::free_coords;
pub(crate) mod generated;
pub(crate) mod host;
pub(crate) mod object_effects;
#[cfg(test)]
mod object_effects_tests;
pub(crate) mod object_ops;
#[cfg(test)]
mod object_ops_tests;
#[cfg(test)]
mod object_ops_extended_tests;
#[cfg(test)]
mod hostility_tests;
pub(crate) mod portal;
pub(crate) mod room_gold;
pub(crate) mod shrines;
pub(crate) mod transition;
pub(crate) mod warp_tile;

#[cfg(test)]
mod portal_tests;
#[cfg(test)]
mod quest_tests;
#[cfg(test)]
mod seeded_tests;
#[cfg(test)]
mod side_dungeon_tests;
#[cfg(test)]
pub(crate) mod spawn_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod ubers_tests;
