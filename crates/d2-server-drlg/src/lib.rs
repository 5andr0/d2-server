#![deny(unsafe_code)]

pub use d2_server_data::*;

pub mod free_coords;
pub mod live_coords;
pub mod path;
pub mod preset_resources;
pub mod quest_ids;
pub mod room_population;
pub mod room_retirement;
pub mod room_untile;
pub mod shared;
pub mod tile_collision;
pub mod umod_init;

#[cfg(test)]
mod initial_spawn_tests;

#[cfg(test)]
mod act1_town_tile_tests {
    include!("preset_resources/act1_town_tile_tests.rs");

    mod shared_tile_links {
        include!("preset_resources/act1_shared_tile_link_tests.rs");
    }
}
