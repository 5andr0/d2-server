#!/bin/sh
# Native end-to-end check of the real d2-server executable, in one cargo test launch.
#
# Every selected case starts the built executable as a child process and drives it with a
# scripted 1.14d client over TCP:
#   realm store     serve-realm --admission-probe: registration, CREATE, vouch, logon, JoinAct, save, close,
#                   reload of a store-written save, two seats with fenced terminal writes
#   live session    serve-realm (live world): two clients join the generated encampment, run
#                   to the Blood Moor, fight and kill, pick up, drink, die and resurrect,
#                   save; a restarted process readmits the items, quest record and position
#   local live walk serve-character --live-world: two saved characters walk into the Blood
#                   Moor, rewrite saves in place, and a restarted process readmits them
#   fight and kill  serve-character prepared target: strike, defeat, persisted reward,
#                   restart and rejoin
#   item pickup     serve-character prepared loot: drop, pickup, save, restart and rejoin
#   save/restart    serve-character --persist: every save trigger and process restarts,
#                   fresh characters of every class created, saved and reloaded
#
# Usage (from anywhere inside the checkout):
#   D2_SERVER_TEST_DATA=/path/to/Diablo-II scripts/native-e2e.sh [extra libtest args]
set -eu

cd "$(dirname "$0")/.."

: "${D2_SERVER_TEST_DATA:?set D2_SERVER_TEST_DATA to the installed Diablo II directory}"

exec_cases() {
    cargo test --release --locked --test counter_host -- --include-ignored --exact --test-threads=1 "$@" \
        realm_executable_admits_one_vouched_saved_character \
        realm_executable_reloads_raw_hotkey_save_in_huffman \
        realm_two_seats_write_fenced_terminal_hotkeys \
        realm_live_world::realm_live_world_plays_two_characters_through_the_blood_moor_across_a_restart \
        realm_live_world::character_live_world_walks_two_saves_into_the_blood_moor_and_readmits_the_rewritten_save \
        scalar_character_executable_strikes_authored_target_and_readmits \
        scalar_character_executable_persists_authored_target_reward_after_defeat \
        scalar_character_executable_persists_picked_up_authored_loot \
        persisted_character_survives_every_save_trigger_and_process_restarts \
        fresh_character_creation::fresh_characters_of_every_class_are_created_saved_and_reloaded
}

exec_cases "$@"
