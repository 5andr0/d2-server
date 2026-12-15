#![deny(unsafe_code)]

pub mod archives;
pub mod data_source;
pub mod data_tables;
pub mod diablo_clone;
pub mod ds1_header;
pub mod dt1_record;
pub mod mods;
pub mod object_timers;
pub mod properties;
pub mod ragdoll_mod;
pub mod seed;
pub mod terror_zone;
pub mod unit_guids;
pub mod unit_timers;

#[cfg(test)]
mod installed_archive_tests;
