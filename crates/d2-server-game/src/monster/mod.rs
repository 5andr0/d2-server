//! Monster AI, class data, melee hit checks and damage rolls.
//!
//! `live` runs the area simulation and `encounter` serves it over TCP.
#![cfg_attr(not(test), allow(dead_code))]

pub(crate) mod ai;
mod ai_act1;
mod ai_act2;
mod ai_act3;
mod ai_act4;
mod ai_act5;
mod ai_act5_minions;
mod ai_act5_siege;
mod ai_pet;
mod ai_hire;
mod ai_npc;
mod ai_baal;
mod ai_boss;
mod ai_shadow;
mod ai_move;
mod ai_scan;
mod ai_special;
mod ai_uber;
pub(crate) mod anim;
pub(crate) mod components;
pub(crate) mod boundary;
pub(crate) mod damage;
pub(crate) mod defense;
pub(crate) mod encounter;
pub(crate) mod experience;
mod general_ai_table;
pub(crate) mod hit;
pub(crate) mod live;
pub(crate) mod mon_type;
pub(crate) mod monprop;
pub(crate) mod monstats;
pub(crate) mod msg;
pub(crate) mod sequences;
pub(crate) mod states;
pub(crate) mod tables;
pub(crate) mod unit_queue;

#[cfg(test)]
mod ai_tests;
#[cfg(test)]
mod ai_vectors;
#[cfg(test)]
mod hit_tests;
#[cfg(test)]
mod hit_vectors;
#[cfg(test)]
mod damage_tests;
#[cfg(test)]
mod damage_vectors;
#[cfg(test)]
pub(crate) mod live_tests;
#[cfg(test)]
mod think_tests;
