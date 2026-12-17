#![deny(unsafe_code)]

pub use d2_server_drlg::*;

pub mod accepted_frame;
pub mod act_environment;
pub mod admission_readiness;
pub mod archive_admission;
pub mod character;
pub mod counter;
pub mod egress;
pub mod frame_pacing;
pub mod ground_item_sweep;
pub mod host;
pub mod in_game_dispatch;
pub mod item;
pub mod live_handoff;
pub mod mod_hooks;
pub mod monster;
pub mod multi_peer;
pub mod npc;
mod player_classes;
pub mod quest;
pub mod realm_proof;
pub mod room_object;
pub mod room_visibility;
pub mod save_transfer;
pub mod serve;
pub mod session;
pub mod stall_profile;
pub mod tick;
pub mod transport;
pub mod world;

#[cfg(test)]
#[path = "character/series_route_tests.rs"]
mod series_route_tests;
#[cfg(test)]
mod data_table_parity_tests;
#[cfg(test)]
#[path = "quest/live_quest_tests.rs"]
mod live_quest_tests;

#[cfg(test)]
mod moor_border_tests {
    mod level_population_tests;
    mod live_handoff_tests;
    mod themes_tests;
}

#[cfg(test)]
mod tests {
    mod archive_room_install_tests;
    mod archive_room_runtime_tests;
    mod open_border_vis_tests;

    mod archive_activation_tests;
    mod archive_admission_tests;
    mod archive_admission_wire_tests;
    mod archive_room_removal_tests;
}
