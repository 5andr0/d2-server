//! Monster treasure drops, ground items and inventory operations.
#![cfg_attr(not(test), allow(dead_code))]

pub(crate) mod affix;
pub(crate) mod belt_steal;
pub(crate) mod belt_use;
#[cfg(test)]
mod item_spell_tests;
pub(crate) mod body;
#[cfg(test)]
pub(crate) mod affix_tests;
#[cfg(test)]
mod affix_vectors;
pub(crate) mod calc;
pub(crate) mod corpse;
pub(crate) mod cube;
#[cfg(test)]
mod cube_tests;
#[cfg(test)]
mod cube_vectors;
pub(crate) mod drop;
pub(crate) mod drop_spot;
pub(crate) mod equip;
#[cfg(test)]
mod drop_tests;
#[cfg(test)]
mod drop_vectors;
pub(crate) mod generate;
pub(crate) mod identify;
pub(crate) mod inactive;
pub(crate) mod inventory_grid;
pub(crate) mod inv_ops;
#[cfg(test)]
pub(crate) mod item_save_replenish_tests;
#[cfg(test)]
mod itemtail_tests;
#[cfg(test)]
pub(crate) mod permanent_consumable_tests;
pub(crate) mod ground;
mod native_drop;
#[cfg(test)]
mod ground_unique_tests;
pub(crate) mod hireling;
pub(crate) mod native;
pub(crate) mod pickable;
pub(crate) mod pickup;
pub(crate) mod replenish;
pub(crate) mod resistance_scroll;
pub(crate) mod room_gold;
pub(crate) mod runeword;
pub(crate) mod socket;
#[cfg(test)]
mod pickup_tests;
pub(crate) mod save;
pub(crate) mod serialize;
pub(crate) mod skill_select;
pub(crate) mod skill_use;
pub(crate) mod swap;
pub(crate) mod corpse_pickup;
pub(crate) mod stack;
pub(crate) mod stats;
pub(crate) mod statlist;
#[cfg(test)]
mod statlist_tests;
#[cfg(test)]
mod statlist_vectors;
pub(crate) mod tables;
pub(crate) mod tc;
pub(crate) mod trade;
pub(crate) mod walk;
