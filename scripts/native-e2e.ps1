# Native end-to-end check of the real d2-server executable on Windows, in one cargo test
# launch. The selected cases match scripts/native-e2e.sh.
#
#   $env:D2_SERVER_TEST_DATA = 'C:\Program Files (x86)\Diablo II'
#   .\scripts\native-e2e.ps1 [extra libtest args]
#
# -Target builds and tests that target triple, so the cases start that target's executable.
# -Toolchain selects a rustup toolchain (cargo +TOOLCHAIN). The SDK-free GNU build:
#   .\scripts\native-e2e.ps1 -Toolchain 1.99.1-x86_64-pc-windows-gnu -Target x86_64-pc-windows-gnu
param(
    [string] $Target = '',
    [string] $Toolchain = '',
    [Parameter(ValueFromRemainingArguments = $true)][string[]] $Extra = @()
)

$ErrorActionPreference = 'Stop'
if (-not $env:D2_SERVER_TEST_DATA) { throw 'set D2_SERVER_TEST_DATA to the installed Diablo II directory' }

$cases = @(
    'realm_executable_admits_one_vouched_saved_character',
    'realm_executable_reloads_raw_hotkey_save_in_huffman',
    'realm_two_seats_write_fenced_terminal_hotkeys',
    'realm_live_world::realm_live_world_plays_two_characters_through_the_blood_moor_across_a_restart',
    'realm_live_world::character_live_world_walks_two_saves_into_the_blood_moor_and_readmits_the_rewritten_save',
    'scalar_character_executable_strikes_authored_target_and_readmits',
    'scalar_character_executable_persists_authored_target_reward_after_defeat',
    'scalar_character_executable_persists_picked_up_authored_loot',
    'persisted_character_survives_every_save_trigger_and_process_restarts',
    'fresh_character_creation::fresh_characters_of_every_class_are_created_saved_and_reloaded'
)

$cargo = @()
if ($Toolchain) { $cargo += "+$Toolchain" }
$cargo += @('test', '--release', '--locked')
if ($Target) { $cargo += @('--target', $Target) }
$cargo += @('--test', 'counter_host', '--', '--include-ignored', '--exact', '--test-threads=1')

Push-Location (Join-Path $PSScriptRoot '..')
try {
    & cargo @cargo @Extra @cases
    exit $LASTEXITCODE
} finally {
    Pop-Location
}
