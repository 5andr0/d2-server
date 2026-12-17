use std::{
    collections::{BTreeMap, btree_map::Entry},
    env,
    error::Error,
    ffi::{OsStr, OsString},
    fmt::Write as _,
    fs,
    io::{self, Write},
    net::{SocketAddr, TcpListener},
    num::NonZeroU16,
    ops::Range,
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};

use d2_server::{
    data_source::{self, DataKind, DataRoot},
    multi_peer,
    transport::{Compression, Connection},
};

use d2_save::save_header::{SaveHeader, VERSION as SAVE_VERSION};
use d2_gs::{d2gs_messages::{ClientMessage, ServerMessage}, movement::{MoveCommand, ServerMotion}};

use d2_server::{
    character, ds1_header, dt1_record, preset_resources, realm, tcpip, tile_collision,
    host::announce,
    serve::{data_kind_option, prepared_number, serve_application},
};

mod realm_character;

const USAGE: &str = "\
Usage:
  d2-server check-data [--data-dir PATH] [--data legacy|d2r] [--mod-dir PATH] [--d2r-unverified-build]
      [--classic] --d2r-report
  d2-server check-data [--data-dir PATH] [--data legacy|d2r] [--mod-dir PATH] [--d2r-unverified-build]
      [--classic] [--preset-metadata | --preset-layout | --preset-cell PLANE X Y | --tile-collision-record INDEX] MEMBER...
  d2-server check-data [--data-dir PATH] [--classic] --preset-object INDEX DS1_MEMBER...
  d2-server check-data [--data-dir PATH] [--classic] --preset-collision X Y
      [--preset-object-anchor INDEX TILE_X TILE_Y BLOCK_MASK] DS1_MEMBER DT1_MEMBER...
  d2-server check-data [--data-dir PATH] [--classic] --preset-resources DEF LEVEL_TYPE FILE_SLOT
      [--preset-collision X Y [--preset-object-anchor INDEX TILE_X TILE_Y BLOCK_MASK]]
  d2-server check-save [--selected-skills] PATH
  d2-server check-save --saved-stats [--data-dir DIR] [--data legacy|d2r] [--mod-dir PATH]
      [--d2r-unverified-build] PATH
  d2-server serve-probe [--listen LOOPBACK:PORT] [--huffman]
  d2-server serve-egress --fixture PATH [--listen LOOPBACK:PORT]
  d2-server serve-counter [--data-dir PATH] --save PATH --profile NAME --game-hash N --game-token N
      [--data legacy|d2r] [--mod-dir PATH] [--d2r-unverified-build]
      [--peer-profile NAME --peer-save PATH]
      [--game-name NAME] [--listen LOOPBACK:PORT] [--huffman] [--sessions N] [--exit-after SECONDS]
      [--exit-on-input-end]
  d2-server serve-character [--data-dir PATH] --save PATH --game-hash N --game-token N
      [--data legacy|d2r] [--mod-dir PATH] [--d2r-unverified-build]
      [--peer-save PATH | --save-out PATH | --persist | --open-host]
      [--paired-save-out WINNER_OUT]
      [--initialize-fresh TEMPLATE]
      [--prepared-room (SLOT | seeded START_SEED) X Y WIDTH HEIGHT TILE_X TILE_Y ENTRY_X ENTRY_Y BLOCK_MASK]
      [--prepared-peer-entry X Y]
      [--prepared-act MAP_SEED OBJECT_SEED CYCLE TICKS ECLIPSE]
      [--prepared-act-transition FRAME CYCLE TICKS ECLIPSE]
      [--prepared-companion (primary | secondary) SEED NAME_INDEX SAVED_TYPE CLASS_ID X Y STRING_ID]
      [--prepared-saved-companion (primary | secondary) TABLE_TSV X Y]
      [--prepared-neighborhood single-room|generated-floor|ordinary-floor-walk]
      [--ordinary-walk-slab TILE_X TILE_Y CELLS_FILE ...]
      [--prepared-level-link LEVEL SLOT X Y WIDTH HEIGHT TILE_X TILE_Y BLOCK_MASK TOWN_X TOWN_Y LEVEL_X LEVEL_Y]
      [--prepared-waypoint X Y UNIT_ID CLASS_ID REACH]
      [--prepared-object X Y UNIT_ID CLASS_ID MODE]...
      [--prepared-player-emotes] [--egress-frames | --scripted-load-complete]
      [--live-world [--difficulty 0|1|2] [--game-seed SEED]]
      [--prepared-den-cleared] [--prepared-diablo-killed ELAPSED_MS]
      [--prepared-idle-status FRAMES]
      [--prepared-owner-life-recurrence FIRST_DELAY PERIOD AMOUNT_Q8]
      [--prepared-idle-experience FRAMES TOTAL] [--prepared-strength-allocation]
      [--prepared-room-rect X Y WIDTH HEIGHT]...
      [--prepared-latch X Y UNIT_ID CLASS_ID OPEN_AFTER ANIM_FRAMES]
      [--prepared-timed-door X Y UNIT_ID]
      [--prepared-restored-shrine X Y PREVIOUS_GUID SAVED_FRAME DEADLINE]
      [--prepared-latch-close-after FRAMES]
      [--prepared-latch-sound AFTER_FRAMES SOUND_ID]
      [--prepared-event-accounts PRIMARY_ACCOUNT SECONDARY_ACCOUNT]
      [--prepared-encounter (X Y ACTOR_HP OWNER_LIFE_Q8 DELAY PERIOD RADIUS SEED |
                             resident X Y UNIT_ID CLASS_ID LIFETIME_FRAMES)]
      [--prepared-owner-life-from-save] [--prepared-owner-alignment-state]
      [--prepared-equipped-root] [--authored-quest-bootstrap]
      [--prepared-resident-state STATE_ID ON_AFTER ACTIVE_FRAMES]
      [--prepared-resident-position-on-clear]
      [--prepared-resident-state-stat STAT_ID PARAM VALUE]
      [--prepared-resident-prompt ON_AFTER RADIUS]
      [--prepared-quest-prompt SIZE_X]
      [--prepared-resident-interaction RADIUS]
      [--prepared-target UNIT_ID CLASS_ID STRIKE_DAMAGE STRIKE_RADIUS STRIKE_RECOVERY]
      [--prepared-actor-step FRAME X Y | --prepared-actor-patrol FIRST_DELAY PERIOD SEED | --prepared-actor-target-run FRAME]
      [--prepared-actor-cue FRAME SKILL_ID SKILL_LEVEL X Y MARKER_UNIT_ID MARKER_CLASS_ID]
      [--prepared-actor-cue-marker-lifetime FRAMES]
      [--prepared-target-reward STAT_ID PACKED_VALUE]
      [--prepared-target-loot UNIT_ID CODE FORMAT COMPONENT REACH BAG_X BAG_Y]
      [--prepared-target-loot-lifetime FRAMES]
      [--prepared-target-loot-sweep-lifetime FRAMES]
      [--game-name NAME] [--listen LOOPBACK:PORT] [--huffman] [--sessions N] [--exit-after SECONDS]
      [--exit-on-input-end]
  d2-server create-realm-character --d2r --data-dir PATH
  d2-server inspect-realm-character --d2r --data-dir PATH
  d2-server serve-realm [--d2r] [--shared-stash] --data-dir PATH --store ADDR --gsid N --game-id N
      [--data legacy] [--mod-dir PATH]
      [--realm-proof-cert PATH --realm-proof-key PATH [--realm-proof-bans PATH] [--realm-proof-ttl SECONDS]
       [--realm-proof-login-limit N] [--realm-proof-require-rotw]]
      [--soj-threshold N] [--game-count N] [--game-slots 1..64 (1..2 with --admission-probe)] [--seats 1..8]
      [--public-d2gs-game ID NAME]...
      [--listen ADDR] [--advertise IPV4:PORT] [--huffman] [--write-saves] [--exit-after SECONDS]
      [--exit-on-input-end] [--live-world | --admission-probe] [--game-seed SEED]
  d2-server serve-tcpip -ip ADDR[:PORT] [--d2r] [--shared-stash] [--data-dir PATH] [--data legacy|d2r] [--mod-dir PATH]
      [--realm-proof-cert PATH --realm-proof-key PATH [--realm-proof-bans PATH] [--realm-proof-ttl SECONDS]
       [--realm-proof-login-limit N]]
      [--seats 1..8] [--game-seed SEED] [--exit-on-input-end]
      [--game-name NAME [--difficulty normal|nightmare|hell] [--edition 1|2|3] [--hardcore] [--classic] [--terror-zones on|off]]
  d2-server serve-control [--d2r] [--shared-stash] [--data-dir PATH] [--data legacy|d2r] [--mod-dir PATH]
      [--realm-proof-cert PATH --realm-proof-key PATH [--realm-proof-bans PATH] [--realm-proof-ttl SECONDS]
       [--realm-proof-login-limit N]]
      [--d2r-unverified-build] [--debug-commands]

--data-dir selects the classic MPQ directory, a D2R installation (.build.info) or a complete
extraction (data/global/dataversionbuild.txt). --data explicitly selects the layout. With no
path on Windows, look for D2R in the registry and then Program Files. Classic MPQs and
serve-realm require an explicit path.
--mod-dir (alias --config-dir) overrides tables using data/global/excel/*.txt or a folder of
raw .txt tables. Maps, strings and animations come from the base data.
--mods-dir PATH loads modular mod packages (<mod>/mod.toml with keyed table patches, wasmi Wasm
plugins, and native Rust plugins) across all data layouts including --d2r. Pass --no-mods to
disable modular mod loading even when --mods-dir is supplied.
On serve-tcpip and serve-control, --d2r selects native D2R tables and requires native negotiation.
There it implies --data d2r and excludes --data legacy, --mod-dir, --config-dir, --d2r-unverified-build
and --classic. Without --d2r the protocol stays 1.14d, even with --data d2r or a detected D2R path.
On serve-tcpip, serve-control and serve-realm, --shared-stash requires --d2r build 95032
and clients that negotiate shared storage. On serve-realm it also requires --write-saves.
In compatibility mode the server converts D2R tables to 1.14d content, values and message
and save field widths. No classic install is needed. A table that lacks a required row or
column or needs a wider field is refused. The rules name the builds they were checked against.
Where supported, --d2r-unverified-build applies those rules to another build with a warning.
check-data --d2r-report prints what the conversion changed.
Characters saved in D2R compatibility mode are marked and loaded only in that mode.
serve-realm does not take --data d2r.
check-data reads named members from the installed data.
Use --preset-metadata with .ds1 members to include their header fields.
Use --preset-layout with .ds1 members to include grid and object table spans.
Use --preset-cell PLANE X Y with one .ds1 member to show one raw cell at zero-based coordinates in physical plane order.
Use --preset-object INDEX with .ds1 members to show one raw object record by zero-based index.
Use --preset-collision X Y to show five rows of raw collision bytes at one zero-based DS1 cell using only the named DT1 members.
Use --preset-object-anchor with --preset-collision to show a checked world-subtile position.
Supply a zero-based object index, signed world tile origin of the crop, and decimal blocking byte.
Use --preset-resources DEF LEVEL_TYPE FILE_SLOT to list the selected DS1 and its declared DT1 members with archive provenance.
Combine --preset-resources with --preset-collision to inspect collision using the declared members.
Use --tile-collision-record INDEX with .dt1 members to show one zero-based record and its collision bytes in top-first rows.
check-save validates a legacy character save envelope and prints its metadata.
Use --selected-skills to include the four stored hand selection records.
Use --saved-stats to show stored base and changed stat entries before any runtime adjustments.
serve-probe accepts one local connection and responds to D2GS pings for transport testing.
serve-counter runs the persistent counter application. Supply both peer options for two profiles sharing one frame clock.
serve-character admits saved characters read-only by default. Add --peer-save to admit two on one host.
Use --live-world with --peer-save and --data-dir to place both saved characters in one live game on the
generated Act I world (the realm's live game); departures and checkpoints rewrite both saves in place.
--game-seed forces the game seed (GameSetForcedGameSeed) instead of the clock.
Use --initialize-fresh TEMPLATE with --save FRESH and --save-out OUT for one local character.
The initialized template supplies starting stats and skills. A loaded session can export the result
to OUT on departure. Use this with ordinary scalar admission or a prepared single room.
Use --prepared-room for local character admission. Supply the saved town preset's zero-based file slot
or seeded START_SEED with a decimal preset start seed. Then give the DS1 crop X Y WIDTH HEIGHT,
the room's world tile origin, its world subtile entry, and a decimal blocking byte.
With --prepared-room and --peer-save, use --prepared-peer-entry X Y for the second character's world subtile entry.
With --prepared-room, use --prepared-act to supply fixed decimal game seeds and an environment snapshot.
CYCLE is 0 through 5, TICKS is nonnegative, and ECLIPSE is 0 or 1.
Use --prepared-act-transition with a complete prepared pair and its initial --prepared-act.
FRAME is the one-based accepted game frame for the next timer snapshot.
For paired authored weighted-floor archives, generated-floor requires a seeded 5x3 preset crop,
marker-center entries (5 * tile + 3), and a prepared act.
ordinary-floor-walk uses that same floor with two unmodified Classic saves, full integral life,
and class WalkVelocity 6. It advances clear cardinal coordinate Walks on accepted game frames.
To supply adjoining rooms, repeat --ordinary-walk-slab in west-to-east order. Each file holds
40 by 40 little-endian u16 masks. Set the prepared crop to the full 8-tile-high strip.
Use --prepared-neighborhood single-room with --prepared-room and --prepared-act when the configured room
is the entire nearby-room set for each character.
Repeat --prepared-object with a complete prepared single room for one local character to place an
authored objects.txt class in the owner's town room. The hosted game creates it on the first frame
after the load and runs its timers; only init functions 0, 22, 24 and 58 are supported.
Use --prepared-waypoint with a complete prepared single room for one local character.
Supply world subtile coordinates and positive UNIT_ID and REACH. Add --save-out to retain activation.
Use --prepared-idle-status for one timed idle status from a qualified read-only Classic character
in a single prepared room without an encounter. Supply a positive delay in accepted frames
after the first ready owner tick.
Use --prepared-owner-life-recurrence with a read-only local character, --prepared-room,
--prepared-act, and --prepared-neighborhood single-room. Supply a positive first delay and
period in accepted frames and a positive life addition in units of 1/256 life.
The timer starts at the first ready owner tick and caps at the qualified save's maximum life.
Use --prepared-strength-allocation with a plain prepared single room, act, and --save-out.
A qualified Classic owner may spend available points on strength, one point per request.
Use --prepared-idle-experience with --save-out and a complete prepared single room and act.
Supply a positive number of accepted owner frames after written readiness and a decimal
absolute experience total from 65535 through 2147483647. A qualified existing zero field
receives one owner update. The earned value is written on terminal save.
Repeat --prepared-room-rect with --prepared-room and --prepared-act to partition the crop into authored rooms.
X and Y are crop-relative tile coordinates. Rectangles must cover the crop without overlaps.
The partition cannot be combined with --prepared-neighborhood.
Use --prepared-latch with paired saved characters, a prepared act, both entries, and a complete prepared neighborhood.
Supply unsigned decimal world subtiles and object IDs. OPEN_AFTER is a positive accepted-frame delay
after the first ready viewer sees the latch. ANIM_FRAMES may be zero.
Add --prepared-latch-close-after to close once after a positive number of accepted frames
from opening completion. The latch waits for both placed owners to clear its subtile.
Add --prepared-latch-sound for one authored latch cue. Supply a positive accepted-frame delay
and an unsigned decimal 16-bit sound ID. The timer starts at the first latch assignment staged
after the host observes that the viewer's 0x04 write completed.
Use --prepared-player-emotes with a complete prepared pair to enable numeric player phrases 25 through 32.
A single character runs its load and in-game output through the egress game by default
(--egress-frames): the queued JoinAct load with its changed-stat passes and vitals priming,
queued replies, the UpdateClients join sequence instead of a bare 0x04, and vitals status
updates at each dispatch. --scripted-load-complete keeps the earlier scripted load and 0x04
for the transition. A paired host with prepared rooms opts in with --egress-frames: one egress
game per hosted game, each player's init right after the 0x07 of its room in the other's load,
and the roster's membership rows in each recipient's UpdateSingleClient.
With the egress game, --prepared-den-cleared places the owner just after the last Den of Evil
kill (credited, notification timer armed) and --prepared-diablo-killed ELAPSED_MS (between
90000 and 95000) just after Diablo's death; the quest clock fires their timers every 20 frames.
The next ready observation can send one pending cue per speaker to the owner and an established nearby peer.
Use --prepared-timed-door in a plain paired neighborhood to place a class 449 gate.
Supply its center in world subtiles and a nonzero object GUID. A nearby player with
an empty cursor can open or close it. The gate reads its opening duration from objects.bin.
Use --prepared-restored-shrine in a paired expansion Act I starting neighborhood
to restore one saved Health Shrine. X and Y are world subtiles. The first ready
owner in view after SAVED_FRAME realizes it. DEADLINE is its absolute reset
frame, or zero when the saved shrine has no timer.
A graceful leave and an idle watchdog departure always send the remaining player an event with an
empty account. With a complete prepared pair, --prepared-event-accounts names the account of each
seat in its join, graceful leave and watchdog events.
Supply an account of 1 to 15 printable ASCII bytes for each seat, in primary then secondary order.
Use --prepared-encounter with --prepared-room, --prepared-act, and either
--prepared-neighborhood single-room or a complete --prepared-room-rect partition.
For the numeric actor, X and Y specify world subtiles in the entry room. A resident may occupy any checked room. DELAY and PERIOD are measured in frames,
RADIUS in subtiles, and OWNER_LIFE_Q8 in units of 1/256 life.
Use --prepared-owner-life-from-save with one local character in a complete prepared single room
and a numeric encounter without --prepared-target. Supply OWNER_LIFE_Q8 in the encounter.
The option starts the owner from a qualified Classic save's current life. Add --save-out to
retain eligible positive life changes.
Use --authored-quest-bootstrap to send the joining owner the scoped Classic Act I
quest records for initialized empty-inventory saves with zero quest progress or
only Radament completed. The first accepted owner sets the game record.

Use --prepared-equipped-root to publish one authored compact head item during read-only
single-character admission. Supply --prepared-room, --prepared-act, and
--prepared-neighborhood single-room, without an encounter.
Use --prepared-owner-alignment-state with a prepared room, an act, and a complete neighborhood.
The owner's initial state snapshot uses alignment record 105 in states.txt for nosend.
Use --prepared-target with the numeric --prepared-encounter to enable the scripted target.
A target with one character requires --prepared-neighborhood single-room.
A paired numeric encounter requires --prepared-target.
Use --prepared-actor-step with --peer-save and a numeric prepared target for one timed step.
Supply a positive relative frame and a cardinally adjacent destination in the same room in world subtiles.
Use --prepared-actor-patrol with --peer-save and a numeric prepared target for recurring steps.
Supply a positive first delay and period in frames and an unsigned 64-bit seed.
The first delay starts when the primary is ready. Each attempt rearms from its accepted frame,
even when blocked. Each draw selects +X, +Y, -X, or -Y in that order. The target stays in its room.
Use --prepared-actor-cue with --peer-save and a numeric prepared target for one timed cast cue.
Supply a positive relative frame, a skill ID and level, and the marker's world subtile position and IDs.
Add --prepared-actor-cue-marker-lifetime to withdraw the marker a positive number of accepted
frames after the server processes the cue.
Step and patrol can each be combined with the cast cue.
Use --prepared-actor-target-run with the cast cue for one run toward its live marker.
The positive frame delay starts when the primary binds the actor.
Supply decimal integers.
UNIT_ID, STRIKE_DAMAGE, and STRIKE_RECOVERY must be positive. STRIKE_RADIUS is in subtiles
and STRIKE_RECOVERY is in frames.
Use the resident form with --peer-save and --prepared-peer-entry for a timed resident in the prepared rooms.
Supply decimal integers and give X and Y in world subtiles. UNIT_ID and LIFETIME_FRAMES must be positive.
The resident form excludes --prepared-target, --prepared-target-reward, and --prepared-target-loot.
Use --prepared-resident-state to activate one timed state on a prepared resident.
STATE_ID is 0 through 254. ON_AFTER is the delay after the resident gains a ready viewer.
ACTIVE_FRAMES is the active duration. Both time values are positive accepted-frame counts.
Add --prepared-resident-position-on-clear to allow one idle sibling position update
in the primary's timed state clear group when both prepared peers are ready and in view.
Add --prepared-resident-state-stat to carry one stat. STAT_ID must be below 511.
Use an unsigned decimal PARAM and a signed decimal VALUE within the loaded stat's ranges.
Use --prepared-resident-prompt for one authored proximity prompt after the resident's first assignment.
ON_AFTER is a positive accepted-frame delay. RADIUS is an inclusive Manhattan distance in world subtiles.
Use --prepared-quest-prompt with --authored-quest-bootstrap for the Act I returning-player resident (class 4660).
SIZE_X is the authored NPC width in subtiles. Two frames after first assignment it can prompt one nearby
owner whose Normal record marks Radament completed.
Use --prepared-resident-interaction to send NPC info for a nearby owner's interaction with the assigned resident.
RADIUS is an inclusive Manhattan distance in world subtiles from 0 through 65535.
For the client menu, use a selectable resident class with an existing client NPC menu.
Use --prepared-target-reward with --prepared-target and --save-out. Supply decimal integers.
The first earned reward is written to the snapshot on terminal save after the target is defeated.
An unearned reward alone does not publish a snapshot. Eligible independent changes can still be saved.
Use --prepared-target-loot with a prepared target. Supply a printable ASCII item code of up
to four bytes, such as xqz. Shorter codes are padded with trailing spaces. Supply decimal
numbers for the remaining fields. The scripted target drops the item on defeat.
Use --prepared-target-loot-lifetime to expire unclaimed loot after a positive number of accepted frames on the ground.
Use --prepared-target-loot-sweep-lifetime instead to expire unclaimed scalar loot at the first 1500-frame sweep on or after its deadline.
In paired admission, the item is shared and the pickup lasts for the current connection.
Paired pickup into the bag requires a known inventory grid for the saved class.
Use --paired-save-out with --peer-save and --prepared-target-loot to retain the pickup.
Supply one fresh output path. A completed pickup reply and graceful leave write the winner's save.
Use that output as the winner's input to restore the pickup on a new host.
Single-character admission requires --save-out and writes picked-up loot and any earned reward to the same snapshot.
Use --save-out with one character to write a terminal snapshot to a separate file.
Use --persist to rewrite --save (and --peer-save) in place at each periodic, leave, disconnect, timeout and stop save.
Use --open-host to host a LAN or open Battle.net game: the client uploads its save (0x6C) before JoinAct, the game loads that upload, and leave and stop send the save file back in 0xB3 parts. Nothing is written to disk.

--soj-threshold requires --live-world and --write-saves. Use one positive threshold per realm.
Each sale commits the seller's inventory and the shared count together. Expansion, ladder and
hardcore flags partition sales. Only expansion Hell games can spawn Diablo Clone.
Participating vendors consume sold Stones of Jordan.

serve-realm hosts live realm games by default: each game plays the generated world on the server
(walking, combat, items, quests, death and resurrection), and saves carry the live items and experience.
--live-world names this default explicitly. --game-seed fixes the seed of every game's world.
Use serve-realm --d2r for a 3.4 private realm. Choose a separate --listen address and a loopback
--store address. This mode requires --data-dir PATH and a live world. It excludes --admission-probe,
--data, --mod-dir, --config-dir and --d2r-unverified-build.
Use --admission-probe for the isolated Raw edge-backend admission probe instead of the live world.
Use --huffman with a direct realm client that receives the backend's AF 01 greeting.
Use --game-count N to cap successful game creations on consecutive IDs starting at --game-id.
Use --game-slots N to host up to 64 live games at once, within that lifetime limit, each with its own
world and frame clock behind the one game listener. The admission probe hosts one or two games at once.
Each --public-d2gs-game ID NAME authorizes one exact backend game ID and CREATE name for the
public D2GS catalogue. Use an ID in the configured range and a name of 1 to 15 printable ASCII bytes.
An eligible CREATE also requires an empty password. Repeat the option for distinct IDs.
Use --seats 2 through --seats 8 to admit realm-vouched peers on a shared frame clock per game.
Use --write-saves to publish changed intrinsic hotkey bindings to the realm store at session end.
--game-name advertises the hosted game in the D2GS game list (1 to 15 bytes).
--exit-after starts an orderly host stop after a positive number of seconds of serving.
--exit-on-input-end starts the same orderly host or realm stop when standard input reaches its end.
serve-tcpip hosts one TCP/IP game on -ip (port 4000 by default) for up to --seats players (8 by default).
Without --game-name the first client's create request makes the game, and the game ends when that client
leaves. --game-name makes the game at startup with the given mode (normal softcore expansion by default);
it ends when its last player leaves. Each client uploads its character and gets every save of it back.
--terror-zones requires --d2r and --game-name. Eligible games default to on.
Ctrl-C, a termination signal, closing the console window on Windows or (with --exit-on-input-end)
the end of standard input ends the game: every player gets the save of its character before the host
exits with status 0. A second Ctrl-C exits at once with status 130.
serve-control reads the data once and then hosts one serve-tcpip game after another on command.
Commands are JSON lines on standard input; events are JSON lines on standard output, and the log
goes to standard error. It reports ready once the data is read. Commands:
  {\"cmd\":\"host\",\"id\":ID,\"listen\":\"ADDR[:PORT]\",\"seats\":1..8,\"game_seed\":SEED|null,
   \"game\":null|{\"name\":NAME,\"difficulty\":\"normal\"|\"nightmare\"|\"hell\",\"hardcore\":BOOL,\"classic\":BOOL}}
  {\"cmd\":\"stop-host\",\"id\":ID}  {\"cmd\":\"status\",\"id\":ID}  {\"cmd\":\"shutdown\"}
With --d2r the game object also accepts \"terror_zones\" (true or false, defaults to true for each host)
and an optional \"creator\" character name for the eligibility check.
Events: ready, listening, game, player (joined, left), save, host-ended, status, error and bye.
--debug-commands also accepts {\"cmd\":\"debug\",\"id\":ID,\"op\":OP,\"name\":NAME,...}, answered by a
debug event: OP is spawn-monster (class, dx, dy), spawn-item (code, quality, level), warp (level),
player or monster (guid), run for the named player in the hosted game's next frame.
One game runs at a time. shutdown, the end of standard input, Ctrl-C, closing the console window
on Windows and an event output that can no longer be written end a running game as serve-tcpip
does (every player gets its save), then bye follows. Exit status: 0 after bye, 1 when the data
cannot be read (an error event, no ready), 2 for an invalid command line, 130 for a second Ctrl-C.";

fn extract_mod_flags(
    raw_args: impl Iterator<Item = OsString>,
) -> Result<(Option<PathBuf>, bool, Vec<OsString>), String> {
    let mut mods_dir = None;
    let mut no_mods = false;
    let mut remaining = Vec::new();
    let mut iter = raw_args;
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--mods-dir") => {
                if mods_dir.is_some() {
                    return Err("duplicate --mods-dir option".into());
                }
                let value = iter.next().ok_or_else(|| "missing --mods-dir path".to_owned())?;
                mods_dir = Some(PathBuf::from(value));
            }
            Some("--no-mods") => no_mods = true,
            _ => remaining.push(arg),
        }
    }
    Ok((mods_dir, no_mods, remaining))
}

fn main() -> ExitCode {
    let raw_args: Vec<OsString> = env::args_os().skip(1).collect();
    let is_control = raw_args.first().is_some_and(|mode| mode == "serve-control");
    let (mods_dir, no_mods, remaining) = match extract_mod_flags(raw_args.into_iter()) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("{error}");
            return if is_control { ExitCode::from(2) } else { ExitCode::FAILURE };
        }
    };
    let _active_mods = match d2_server::mods::init_server_mods(mods_dir.as_deref(), no_mods, None) {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    if remaining.first().is_some_and(|mode| mode == "serve-control") {
        return serve_control(remaining.into_iter().skip(1));
    }
    match run(remaining.into_iter()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(mut args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    let mode = args.next();
    if mode
        .as_deref()
        .and_then(|arg| arg.to_str())
        .is_some_and(|mode| mode.starts_with("serve-"))
    {
        d2_server::frame_pacing::raise_priority();
    }
    match mode.as_deref().and_then(|arg| arg.to_str()) {
        Some("check-data") => {
            let mut data_dir = None;
            let mut data_kind = None;
            let mut mod_dir = None;
            let mut unverified_build = false;
            let mut expansion = true;
            let mut preset_metadata = false;
            let mut preset_layout = false;
            let mut preset_cell = None;
            let mut preset_object = None;
            let mut preset_collision = None;
            let mut preset_object_anchor = None;
            let mut preset_resources = None;
            let mut tile_collision_record = None;
            let mut d2r_report = false;
            let mut members = Vec::new();
            while let Some(arg) = args.next() {
                match arg.to_str() {
                    Some("--data-dir") if data_dir.is_none() => {
                        data_dir = Some(PathBuf::from(args.next().ok_or("missing --data-dir path")?));
                    }
                    Some("--data") => data_kind = Some(data_kind_option(args.next())?),
                    Some("--mod-dir" | "--config-dir") if mod_dir.is_none() => {
                        mod_dir = Some(PathBuf::from(args.next().ok_or("missing table override path")?));
                    }
                    Some("--d2r-unverified-build") => unverified_build = true,
                    Some("--classic") => expansion = false,
                    Some("--d2r-report") => d2r_report = true,
                    Some("--preset-metadata") => preset_metadata = true,
                    Some("--preset-layout") => preset_layout = true,
                    Some("--preset-cell") if preset_cell.is_none() => {
                        let mut coordinate = || {
                            args.next()
                                .and_then(|value| value.to_str()?.parse::<usize>().ok())
                                .ok_or("--preset-cell requires nonnegative integers for PLANE X Y")
                        };
                        preset_cell = Some((coordinate()?, coordinate()?, coordinate()?));
                    }
                    Some("--preset-object") if preset_object.is_none() => {
                        preset_object = Some(
                            args.next()
                                .and_then(|index| index.to_str()?.parse::<usize>().ok())
                                .ok_or("--preset-object requires a nonnegative index")?,
                        );
                    }
                    Some("--preset-collision") if preset_collision.is_none() => {
                        let mut coordinate = || {
                            args.next()
                                .and_then(|value| value.to_str()?.parse::<usize>().ok())
                                .ok_or("--preset-collision requires nonnegative integers for X Y")
                        };
                        preset_collision = Some([coordinate()?, coordinate()?]);
                    }
                    Some("--preset-object-anchor") if preset_object_anchor.is_none() => {
                        const OPTION: &str = "--preset-object-anchor";
                        preset_object_anchor = Some(PresetObjectAnchorRequest {
                            index: prepared_number(args.next(), OPTION, "INDEX")?,
                            tile_origin: [
                                prepared_number(args.next(), OPTION, "TILE_X")?,
                                prepared_number(args.next(), OPTION, "TILE_Y")?,
                            ],
                            blocking_mask: prepared_number(args.next(), OPTION, "BLOCK_MASK")?,
                        });
                    }
                    Some("--preset-resources") if preset_resources.is_none() => {
                        let mut ordinal = || {
                            args.next()
                                .and_then(|value| value.to_str()?.parse::<i32>().ok())
                                .ok_or("--preset-resources requires integer DEF and LEVEL_TYPE ordinals")
                        };
                        let def = ordinal()?;
                        let level_type = ordinal()?;
                        let file_slot = args
                            .next()
                            .and_then(|value| value.to_str()?.parse::<usize>().ok())
                            .ok_or("--preset-resources requires a nonnegative FILE_SLOT")?;
                        preset_resources = Some((def, level_type, file_slot));
                    }
                    Some("--tile-collision-record") if tile_collision_record.is_none() => {
                        let index = args.next().ok_or("missing --tile-collision-record index")?;
                        tile_collision_record = Some(
                            index
                                .to_str()
                                .and_then(|index| index.parse::<usize>().ok())
                                .ok_or("--tile-collision-record requires a nonnegative index")?,
                        );
                    }
                    Some(member) if !member.starts_with('-') => members.push(member.to_owned()),
                    _ => return Err(format!("invalid check-data argument {arg:?}").into()),
                }
            }
            let data_dir = DataRoot::from_options(data_kind, data_dir)?
                .with_mod_dir(mod_dir)
                .with_unverified_build(unverified_build);
            if d2r_report {
                if data_dir.kind != DataKind::D2r || !members.is_empty() {
                    return Err("--d2r-report requires --data d2r and no member paths".into());
                }
                return print_d2r_report(&data_dir);
            }
            if preset_object_anchor.is_some() && preset_collision.is_none() {
                return Err("--preset-object-anchor requires --preset-collision".into());
            }
            if let Some((def, level_type, file_slot)) = preset_resources {
                if preset_metadata
                    || preset_layout
                    || preset_cell.is_some()
                    || preset_object.is_some()
                    || tile_collision_record.is_some()
                {
                    return Err(
                        "--preset-resources cannot be combined with other check-data inspection options"
                            .into(),
                    );
                }
                if !members.is_empty() {
                    return Err("--preset-resources does not accept archive member paths".into());
                }
                if let Some(cell) = preset_collision {
                    return inspect_declared_preset_collision(
                        &data_dir,
                        expansion,
                        cell,
                        (def, level_type, file_slot),
                        preset_object_anchor,
                    );
                }
                return inspect_preset_resources(&data_dir, expansion, def, level_type, file_slot);
            }
            if members.is_empty() {
                return Err("check-data requires one or more archive member paths".into());
            }
            let required_extension = match (preset_metadata, preset_layout, tile_collision_record) {
                (true, _, Some(_)) => {
                    return Err(
                        "--preset-metadata and --tile-collision-record cannot be combined".into(),
                    );
                }
                (true, true, None) => {
                    return Err("--preset-metadata and --preset-layout cannot be combined".into());
                }
                (false, true, Some(_)) => {
                    return Err(
                        "--preset-layout and --tile-collision-record cannot be combined".into(),
                    );
                }
                (true, false, None) => Some(("--preset-metadata", "ds1")),
                (false, true, None) => Some(("--preset-layout", "ds1")),
                (false, false, Some(_)) => Some(("--tile-collision-record", "dt1")),
                (false, false, None) => None,
            };
            let required_extension = if preset_cell.is_some() {
                if let Some((option, _)) = required_extension {
                    return Err(format!("--preset-cell and {option} cannot be combined").into());
                }
                if members.len() != 1 {
                    return Err("--preset-cell requires exactly one .ds1 member path".into());
                }
                Some(("--preset-cell", "ds1"))
            } else {
                required_extension
            };
            let required_extension = if preset_object.is_some() {
                if let Some((option, _)) = required_extension {
                    return Err(format!("--preset-object and {option} cannot be combined").into());
                }
                Some(("--preset-object", "ds1"))
            } else {
                required_extension
            };
            if let Some(cell) = preset_collision {
                if let Some((option, _)) = required_extension {
                    return Err(
                        format!("--preset-collision and {option} cannot be combined").into(),
                    );
                }
                return inspect_preset_collision(
                    &data_dir,
                    expansion,
                    cell,
                    &members,
                    preset_object_anchor,
                );
            }
            if let Some((option, extension)) = required_extension
                && let Some(member) = members
                    .iter()
                    .find(|member| !has_extension(member, extension))
            {
                return Err(
                    format!("{option} requires .{extension} member paths, got {member:?}").into(),
                );
            }
            let mut archives = data_dir.open(expansion)?;
            let mut failures = 0;
            for member in members {
                match archives.read(&member) {
                    Ok(Some(entry)) => {
                        let metadata = if preset_metadata {
                            ds1_header::Ds1Header::parse(&entry.bytes)
                                .map(|header| Some(header.to_string()))
                        } else if preset_layout {
                            ds1_header::Ds1Layout::parse(&entry.bytes)
                                .map(|layout| Some(layout.to_string()))
                        } else if let Some((plane, x, y)) = preset_cell {
                            ds1_header::Ds1Cell::parse(&entry.bytes, plane, x, y)
                                .map(|cell| Some(cell.to_string()))
                        } else if let Some(index) = preset_object {
                            ds1_header::Ds1Grid::parse(&entry.bytes)
                                .and_then(|grid| grid.source_object(index))
                                .map(|record| {
                                    let flags = record
                                        .flags
                                        .map_or_else(|| "-".to_owned(), |flags| flags.to_string());
                                    Some(format!(
                                        "object={index}\tkind={}\tid={}\tx={}\ty={}\tflags={flags}",
                                        record.kind, record.id, record.x, record.y,
                                    ))
                                })
                        } else if let Some(index) = tile_collision_record {
                            dt1_record::Dt1CollisionRecord::parse(&entry.bytes, index)
                                .map(|record| Some(record.to_string()))
                        } else {
                            Ok(None)
                        };
                        match metadata {
                            Ok(Some(metadata)) => println!(
                                "{member}\t{}\t{}\t{metadata}",
                                entry.archive,
                                entry.bytes.len()
                            ),
                            Ok(None) => {
                                println!("{member}\t{}\t{}", entry.archive, entry.bytes.len());
                            }
                            Err(error) => {
                                eprintln!("{member}: {error}");
                                failures += 1;
                            }
                        }
                    }
                    Ok(None) => {
                        eprintln!("{member}: missing from the configured archives");
                        failures += 1;
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        failures += 1;
                    }
                }
            }
            if failures != 0 {
                return Err(format!("{failures} member lookup(s) failed").into());
            }
        }
        Some("check-save") => {
            let first = args.next().ok_or("check-save requires PATH")?;
            let mut pending_path = None;
            let stats_data_dir = if first == "--saved-stats" {
                let mut dir = None;
                let mut kind = None;
                let mut mod_dir = None;
                let mut unverified_build = false;
                while let Some(arg) = args.next() {
                    if arg == "--data-dir" && dir.is_none() {
                        dir = Some(PathBuf::from(args.next().ok_or("missing --data-dir path")?));
                    } else if arg == "--data" {
                        kind = Some(data_kind_option(args.next())?);
                    } else if (arg == "--mod-dir" || arg == "--config-dir") && mod_dir.is_none() {
                        mod_dir = Some(PathBuf::from(args.next().ok_or("missing table override path")?));
                    } else if arg == "--d2r-unverified-build" {
                        unverified_build = true;
                    } else {
                        pending_path = Some(arg);
                        break;
                    }
                }
                Some(
                    DataRoot::from_options(kind, dir)?
                        .with_mod_dir(mod_dir)
                        .with_unverified_build(unverified_build),
                )
            } else {
                None
            };
            let selected_skills = first == "--selected-skills";
            let path = PathBuf::from(if selected_skills || stats_data_dir.is_some() {
                pending_path
                    .or_else(|| args.next())
                    .ok_or("check-save requires PATH")?
            } else {
                first
            });
            if args.next().is_some() {
                return Err("check-save expects one file path".into());
            }
            let data = if let Some(data_dir) = &stats_data_dir {
                data_source::check_save_layout(&path, data_dir.kind)?;
                data_source::read_save_with_layout(&path, data_dir.kind, || fs::read(&path))?
            } else {
                fs::read(path)?
            };
            let header = SaveHeader::parse(&data)?;
            if let Some(data_dir) = stats_data_dir {
                let mut archives = data_dir.open(header.status & 0x20 != 0)?;
                let stats = character::inspect_saved_stats_from_archives(&data, &mut archives)?;
                let mut output = io::stdout().lock();
                for (list, stat) in stats
                    .base_entries()
                    .map(|stat| ("base", stat))
                    .chain(stats.changed_entries().map(|stat| ("changed", stat)))
                {
                    writeln!(
                        output,
                        "{list}\tid={}\tlayer={}\traw=0x{:08x}",
                        stat.id, stat.layer, stat.value as u32,
                    )?;
                }
                return Ok(());
            }
            println!(
                "version={SAVE_VERSION} bytes={} name={:?} class={} level={} status=0x{:02x}",
                data.len(),
                String::from_utf8_lossy(header.name),
                header.class_id,
                header.level,
                header.status,
            );
            if selected_skills {
                for (hand, record) in ["left", "right", "swap-left", "swap-right"]
                    .into_iter()
                    .zip(header.selected_skills)
                {
                    let skill_id = record
                        .skill_id()
                        .map_or_else(|| "-".to_owned(), |id| id.to_string());
                    println!(
                        "selection={hand} skill_word=0x{:04x} skill_id={skill_id} item_index={}",
                        record.skill_word, record.item_index,
                    );
                }
            }
        }
        Some("serve-probe") => {
            let mut listen = SocketAddr::from(([127, 0, 0, 1], 4000));
            let mut compression = Compression::Raw;
            while let Some(arg) = args.next() {
                match arg.to_str() {
                    Some("--listen") => {
                        let value = args.next().ok_or("missing --listen address")?;
                        listen = value.to_str().ok_or("invalid --listen address")?.parse()?;
                    }
                    Some("--huffman") => compression = Compression::Huffman,
                    _ => return Err(format!("invalid serve-probe argument {arg:?}").into()),
                }
            }
            if !listen.ip().is_loopback() {
                return Err("serve-probe requires a loopback address".into());
            }
            serve_probe(listen, compression)?;
        }
        Some("serve-egress") => {
            let mut listen = SocketAddr::from(([127, 0, 0, 1], 0));
            let mut fixture = None;
            while let Some(arg) = args.next() {
                match arg.to_str() {
                    Some("--listen") => {
                        let value = args.next().ok_or("missing --listen address")?;
                        listen = value.to_str().ok_or("invalid --listen address")?.parse()?;
                    }
                    Some("--fixture") => {
                        fixture = Some(PathBuf::from(args.next().ok_or("missing --fixture path")?));
                    }
                    _ => return Err(format!("invalid serve-egress argument {arg:?}").into()),
                }
            }
            if !listen.ip().is_loopback() {
                return Err("serve-egress requires a loopback address".into());
            }
            let fixture = fixture.ok_or("serve-egress requires --fixture PATH")?;
            let config = d2_server::egress::host::FrameHost::parse(&std::fs::read_to_string(fixture)?)?;
            let listener = std::net::TcpListener::bind(listen)?;
            println!("listening {}", listener.local_addr()?);
            io::stdout().flush()?;
            let report = d2_server::egress::host::serve_frame_host(&listener, &config)?;
            print!("{}", report.to_text());
        }
        Some(mode @ ("serve-counter" | "serve-character")) => serve_application(mode, args)?,
        Some("create-realm-character") => realm_character::run(args, realm_character::Action::Create)?,
        Some("inspect-realm-character") => realm_character::run(args, realm_character::Action::Inspect)?,
        Some("serve-realm") => serve_realm(args)?,
        Some("serve-tcpip") => serve_tcpip(args)?,
        Some("-h" | "--help") => println!("{USAGE}"),
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

/// Load every text table the host reads under the d2r layout and print what loading changed,
/// each table that was refused, and the count of each kind of change.
fn print_d2r_report(data_dir: &DataRoot) -> Result<(), Box<dyn Error>> {
    let mut data = data_dir.open(true)?;
    let mut output = io::stdout().lock();
    let mut refused = 0;
    for table in data_source::d2r::REPORTED_TABLES {
        let member = format!(r"data\global\excel\{table}.txt");
        match data.read(&member) {
            Ok(Some(found)) => writeln!(output, "loaded {member} from {} ({} bytes)", found.archive, found.bytes.len())?,
            Ok(None) => writeln!(output, "missing {member}")?,
            Err(error) => {
                refused += 1;
                writeln!(output, "refused {member}: {error}")?;
            }
        }
    }
    for member in [data_source::ANIMDATA, data_source::strings::STRING_MEMBERS[0]] {
        if let Err(error) = data.read(member) {
            refused += 1;
            writeln!(output, "refused {member}: {error}")?;
        }
    }
    let compiled = r"data\global\excel\weapons.bin";
    let compile_failed = match data.read(compiled) {
        Ok(Some(_)) => {
            writeln!(output, "compiled the tables")?;
            0
        }
        Ok(None) => {
            writeln!(output, "the compile has no {compiled}")?;
            1
        }
        Err(error) => {
            writeln!(output, "compile failed: {error}")?;
            1
        }
    };
    let report = data.later_report();
    for note in report.notes() {
        writeln!(output, "{note}")?;
    }
    // Values the compiled records cannot hold are listed one by one; other compile notes are
    // only counted.
    let mut compile_counts = std::collections::BTreeMap::new();
    for diagnostic in data.compile_notes() {
        if matches!(diagnostic.note, d2_server::data_tables::Note::ValueOutOfRange { .. }) {
            writeln!(output, "value out of its field: {diagnostic}")?;
        }
        let kind = format!("{:?}", diagnostic.note);
        let kind = kind.split([' ', '{', '(']).next().unwrap_or_default().to_owned();
        *compile_counts.entry(kind).or_insert(0_usize) += 1;
    }
    writeln!(output, "counts:")?;
    for (finding, count) in report.counts() {
        writeln!(output, "  {count:6}  {finding}")?;
    }
    writeln!(output, "  {refused:6}  table refused")?;
    writeln!(output, "  {compile_failed:6}  compile failed")?;
    for (kind, count) in compile_counts {
        writeln!(output, "  {count:6}  compile note {kind}")?;
    }
    Ok(())
}

/// The value of `--data`: the layout of the `--data-dir` directory.
fn has_extension(member: &str, extension: &str) -> bool {
    member
        .rsplit_once('.')
        .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(extension))
}

fn inspect_preset_resources(
    data_dir: &DataRoot,
    expansion: bool,
    def: i32,
    level_type: i32,
    file_slot: usize,
) -> Result<(), Box<dyn Error>> {
    let mut archives = data_dir.open(expansion)?;
    let resources =
        preset_resources::inspect(&mut archives, expansion, def, level_type, file_slot)?;
    let mut output = io::stdout().lock();
    writeln!(
        output,
        "preset\tdef={def}\tlevel_type={level_type}\tfile_slot={file_slot}\tfiles={}\tdt1_mask=0x{:08x}",
        resources.files, resources.dt1_mask,
    )?;
    for (kind, member) in std::iter::once(("ds1", &resources.ds1))
        .chain(resources.dt1.iter().map(|member| ("dt1", member)))
    {
        writeln!(
            output,
            "{kind}\traw={:?}\tmember={:?}\tarchive={}\tbytes={}\tsource={}",
            member.raw_name.as_deref().unwrap_or_default(),
            member.name,
            member.archive,
            member.decoded_bytes,
            member.source,
        )?;
    }
    Ok(())
}

struct PresetObjectAnchorRequest {
    index: usize,
    tile_origin: [i32; 2],
    blocking_mask: u8,
}

fn collision_cell_crop([x, y]: [usize; 2]) -> Option<[Range<usize>; 2]> {
    Some([x..x.checked_add(1)?, y..y.checked_add(1)?])
}

fn inspect_declared_preset_collision(
    data_dir: &DataRoot,
    expansion: bool,
    cell: [usize; 2],
    (def, level_type, file_slot): (i32, i32, usize),
    anchor: Option<PresetObjectAnchorRequest>,
) -> Result<(), Box<dyn Error>> {
    let crop = collision_cell_crop(cell).ok_or_else(|| {
        let [x, y] = cell;
        format!(
            "preset Def {def}, LevelType {level_type}, physical slot {file_slot}: DS1 cell ({x},{y}): coordinate out of range"
        )
    })?;
    let mut archives = data_dir.open(expansion)?;
    let inputs = preset_resources::load_declared_collision_inputs(
        &mut archives,
        expansion,
        def,
        level_type,
        file_slot,
        crop,
    )?;
    print_preset_collision(inputs, cell, anchor)
}

fn inspect_preset_collision(
    data_dir: &DataRoot,
    expansion: bool,
    cell: [usize; 2],
    members: &[String],
    anchor: Option<PresetObjectAnchorRequest>,
) -> Result<(), Box<dyn Error>> {
    let Some((preset_name, tile_names)) =
        members.split_first().filter(|(_, tiles)| !tiles.is_empty())
    else {
        return Err("--preset-collision requires one .ds1 member followed by .dt1 members".into());
    };
    if !has_extension(preset_name, "ds1") {
        return Err(format!(
            "--preset-collision requires a .ds1 first member, got {preset_name:?}"
        )
        .into());
    }
    if let Some(name) = tile_names.iter().find(|name| !has_extension(name, "dt1")) {
        return Err(format!("--preset-collision requires .dt1 tile members, got {name:?}").into());
    }

    let crop = collision_cell_crop(cell).ok_or_else(|| {
        let [x, y] = cell;
        format!("{preset_name}: DS1 cell ({x},{y}): coordinate out of range")
    })?;
    let mut archives = data_dir.open(expansion)?;
    let inputs = preset_resources::load_named_collision_inputs(
        &mut archives,
        preset_name,
        tile_names,
        crop,
    )?;
    print_preset_collision(inputs, cell, anchor)
}

fn print_preset_collision(
    inputs: preset_resources::LoadedCollisionInputs,
    [x, y]: [usize; 2],
    anchor: Option<PresetObjectAnchorRequest>,
) -> Result<(), Box<dyn Error>> {
    let preset_name = &inputs.ds1.name;
    let descriptors = inputs.dt1.into_iter().flat_map(|(_, records)| records);
    let tile_origin = anchor
        .as_ref()
        .map_or([0, 0], |request| request.tile_origin);
    let collision =
        tile_collision::compose_preset_collision(&inputs.grid, tile_origin, descriptors)
            .map_err(|error| format!("{preset_name}: {error}"))?;
    let mut anchor_fields = String::new();
    if let Some(request) = anchor {
        let anchor = collision
            .resolve_preset_object_anchor(&inputs.grid, request.index, request.blocking_mask)
            .map_err(|error| format!("{preset_name}: {error}"))?;
        let [world_x, world_y] = anchor.position;
        let record = anchor.record;
        let flags = record
            .flags
            .map_or_else(|| "-".to_owned(), |flags| flags.to_string());
        write!(
            &mut anchor_fields,
            "\tobject={}\tkind={}\tid={}\tsource_x={}\tsource_y={}\tflags={flags}\tworld_x={world_x}\tworld_y={world_y}",
            request.index, record.kind, record.id, record.x, record.y,
        )?;
    }
    let mut mask = String::new();
    for (index, row) in collision.rows().enumerate() {
        if index != 0 {
            mask.push('/');
        }
        for value in row {
            write!(&mut mask, "{value:02x}")?;
        }
    }
    println!(
        "{preset_name}\t{}\t{}\tx={x}\ty={y}\tcollision={mask}{anchor_fields}",
        inputs.ds1.archive, inputs.ds1.decoded_bytes
    );
    Ok(())
}

fn serve_probe(listen: SocketAddr, compression: Compression) -> io::Result<()> {
    let listener = TcpListener::bind(listen)?;
    announce(&listener)?;

    let (socket, _) = listener.accept()?;
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut connection = Connection::greet(socket, compression)?;
    while let Some(message) = connection.receive()? {
        match message {
            ClientMessage::Move(MoveCommand::Ping { .. }) => {
                connection.send(&ServerMessage::Motion(ServerMotion::Pong { module: 0 }))?;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("transport probe expects a ping, received {:#04x}", message.opcode()),
                ));
            }
        }
    }
    Ok(())
}

/// Exit status of a second interrupt while the first one's orderly stop is still running.
const SECOND_INTERRUPT_STATUS: i32 = 130;

/// The first Ctrl-C, termination signal or console close requests `stop`; a second interrupt
/// exits at once.
fn install_stop_handlers(stop: &d2_server::host::StopHandle) -> Result<(), Box<dyn Error>> {
    #[cfg(unix)]
    stop_signals::install(stop.clone())?;
    #[cfg(windows)]
    {
        let interrupted = stop.clone();
        let signals = std::sync::atomic::AtomicU32::new(0);
        ctrlc::set_handler(move || {
            if signals.fetch_add(1, std::sync::atomic::Ordering::AcqRel) == 0 {
                eprintln!("stopping: saving every player's character");
                interrupted.request_stop();
            } else {
                std::process::exit(SECOND_INTERRUPT_STATUS);
            }
        })?;
        console_close::install(stop.clone())?;
    }
    Ok(())
}

/// SIGINT, SIGTERM and SIGHUP on Unix. The handler only passes each signal and its sender to a
/// thread, which names them in the log and stops the host, or exits on the second signal.
#[cfg(unix)]
mod stop_signals {
    use std::{
        io,
        os::{fd::IntoRawFd as _, unix::net::UnixDatagram},
        sync::atomic::{AtomicI32, Ordering},
    };

    use d2_server::host::StopHandle;
    use nix::{
        errno::Errno,
        libc,
        sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction},
    };

    /// The socket end the handler writes a record of each signal to; -1 before `install`.
    static WRITER: AtomicI32 = AtomicI32::new(-1);

    /// A record of one signal: its number, its `si_code`, and the sender's pid and uid, each a
    /// native-endian 32-bit word.
    const RECORD: usize = 16;

    pub(super) fn install(stop: StopHandle) -> io::Result<()> {
        if WRITER.load(Ordering::Acquire) != -1 {
            return Ok(());
        }
        let (reader, writer) = UnixDatagram::pair()?;
        // The handler must not block: a record that does not fit is dropped.
        writer.set_nonblocking(true)?;
        WRITER.store(writer.into_raw_fd(), Ordering::Release);
        std::thread::Builder::new().name("d2-host-signals".into()).spawn(move || {
            let mut record = [0; RECORD];
            let mut received = 0;
            loop {
                match reader.recv(&mut record) {
                    Ok(RECORD) => {}
                    Ok(_) => continue,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return,
                }
                received += 1;
                if received > 1 {
                    std::process::exit(super::SECOND_INTERRUPT_STATUS);
                }
                eprintln!("stopping ({}): saving every player's character", describe(&record));
                stop.request_stop();
            }
        })?;
        let action = SigAction::new(
            SigHandler::SigAction(handler),
            SaFlags::SA_SIGINFO | SaFlags::SA_RESTART,
            SigSet::empty(),
        );
        for signal in [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP] {
            // SAFETY: `handler` only reads its arguments, makes one write call and keeps errno,
            // all of which may run in a signal handler.
            unsafe { sigaction(signal, &action) }?;
        }
        Ok(())
    }

    extern "C" fn handler(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
        let errno = Errno::last_raw();
        // SAFETY: a handler installed with SA_SIGINFO gets a valid `siginfo_t`.
        let (code, pid, uid) = unsafe { sender(&*info) };
        let mut record = [0; RECORD];
        for (word, value) in record.chunks_exact_mut(4).zip([signal, code, pid, uid as i32]) {
            word.copy_from_slice(&value.to_ne_bytes());
        }
        // SAFETY: `record` is valid for its length; a failed write only drops the record.
        unsafe { libc::write(WRITER.load(Ordering::Acquire), record.as_ptr().cast(), RECORD) };
        Errno::set_raw(errno);
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe fn sender(info: &libc::siginfo_t) -> (i32, i32, u32) {
        // SAFETY: the caller passes the `siginfo_t` of a signal.
        unsafe { (info.si_code, info.si_pid(), info.si_uid()) }
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    unsafe fn sender(info: &libc::siginfo_t) -> (i32, i32, u32) {
        (info.si_code, info.si_pid, info.si_uid)
    }

    /// The signal and its sender: a process for a code of 0 or below (`kill`, `sigqueue`,
    /// `tgkill`), otherwise the kernel, such as a terminal's Ctrl-C.
    fn describe(record: &[u8; RECORD]) -> String {
        let word = |index: usize| {
            let bytes: [u8; 4] = record[index * 4..index * 4 + 4].try_into().expect("a 4-byte word");
            i32::from_ne_bytes(bytes)
        };
        let (signal, code, pid, uid) = (word(0), word(1), word(2), word(3) as u32);
        let name = Signal::try_from(signal).map_or_else(|_| format!("signal {signal}"), |signal| signal.as_str().to_owned());
        if code <= 0 {
            format!("{name} from pid {pid} uid {uid}")
        } else {
            format!("{name} from the kernel")
        }
    }
}

#[derive(Debug, Default)]
struct RealmProofCliOptions {
    cert: Option<PathBuf>,
    key: Option<PathBuf>,
    bans: Option<PathBuf>,
    ttl_secs: Option<u16>,
    login_limit: Option<std::num::NonZeroUsize>,
    require_rotw: bool,
}

impl RealmProofCliOptions {
    fn parse_option(
        &mut self,
        arg: &OsStr,
        args: &mut impl Iterator<Item = OsString>,
        allow_require_rotw: bool,
    ) -> Result<bool, Box<dyn Error>> {
        match arg.to_str() {
            Some("--realm-proof-require-rotw") if allow_require_rotw => {
                if self.require_rotw {
                    return Err("--realm-proof-require-rotw may only be specified once".into());
                }
                self.require_rotw = true;
                return Ok(true);
            }
            Some(
                "--realm-proof-cert"
                | "--realm-proof-key"
                | "--realm-proof-bans"
                | "--realm-proof-ttl"
                | "--realm-proof-login-limit",
            ) => {}
            _ => return Ok(false),
        }
        let value = args
            .next()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("missing value for {arg:?}"))?;
        let text = || value.to_str().ok_or("expected a UTF-8 option value");
        match arg.to_str() {
            Some("--realm-proof-cert") => {
                if self.cert.replace(PathBuf::from(value)).is_some() {
                    return Err("--realm-proof-cert may only be specified once".into());
                }
            }
            Some("--realm-proof-key") => {
                if self.key.replace(PathBuf::from(value)).is_some() {
                    return Err("--realm-proof-key may only be specified once".into());
                }
            }
            Some("--realm-proof-bans") => {
                if self.bans.replace(PathBuf::from(value)).is_some() {
                    return Err("--realm-proof-bans may only be specified once".into());
                }
            }
            Some("--realm-proof-ttl") => {
                let ttl: u16 = text()?.parse()?;
                if ttl == 0 || ttl > d2_gs::d2r::MAX_PROOF_TTL_SECS {
                    return Err("--realm-proof-ttl must be 1..=300".into());
                }
                if self.ttl_secs.replace(ttl).is_some() {
                    return Err("--realm-proof-ttl may only be specified once".into());
                }
            }
            Some("--realm-proof-login-limit") => {
                let limit: std::num::NonZeroUsize = text()?.parse()?;
                if self.login_limit.replace(limit).is_some() {
                    return Err("--realm-proof-login-limit may only be specified once".into());
                }
            }
            _ => unreachable!(),
        }
        Ok(true)
    }

    fn build(
        &self,
        default_require_rotw: bool,
    ) -> Result<Option<std::sync::Arc<d2_server::realm_proof::RealmProofGate>>, Box<dyn Error>> {
        match (&self.cert, &self.key) {
            (None, None) => {
                if self.bans.is_some()
                    || self.ttl_secs.is_some()
                    || self.login_limit.is_some()
                    || self.require_rotw
                {
                    return Err(
                        "realm proof options require both --realm-proof-cert and --realm-proof-key"
                            .into(),
                    );
                }
                Ok(None)
            }
            (Some(cert), Some(key)) => {
                let gate = d2_server::realm_proof::RealmProofGate::from_pem_files(
                    cert,
                    key,
                    self.bans.as_deref(),
                    self.require_rotw || default_require_rotw,
                    self.ttl_secs
                        .unwrap_or(d2_server::realm_proof::DEFAULT_CHALLENGE_TTL_SECS),
                    self.login_limit,
                )?;
                Ok(Some(std::sync::Arc::new(gate)))
            }
            _ => Err("realm proof requires both --realm-proof-cert and --realm-proof-key".into()),
        }
    }
}

fn serve_tcpip(args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    let (config, exit_on_input_end, shared_stash, realm_proof_opts) = parse_tcpip_config(args)?;
    let realm_proof = realm_proof_opts.build(false)?;
    let stop = d2_server::host::StopHandle::default();
    install_stop_handlers(&stop)?;
    if exit_on_input_end {
        let input_end = stop.clone();
        std::thread::Builder::new()
            .name("d2-host-input-end".into())
            .spawn(move || {
                let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
                input_end.request_stop();
            })?;
    }
    tcpip::serve_until_with_options(config, &stop, shared_stash, realm_proof)?;
    Ok(())
}

fn serve_control(args: impl Iterator<Item = OsString>) -> ExitCode {
    use d2_server::control;
    let (data_root, debug_commands, shared_stash, realm_proof_opts) =
        match parse_control_config(args) {
            Ok(config) => config,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::from(control::EXIT_USAGE);
            }
        };
    let realm_proof = match realm_proof_opts.build(false) {
        Ok(gate) => gate,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(control::EXIT_USAGE);
        }
    };
    d2_server::frame_pacing::raise_priority();
    let started = (|| -> Result<_, Box<dyn Error>> {
        let interrupt = d2_server::host::StopHandle::default();
        install_stop_handlers(&interrupt)?;
        Ok((event_output::take()?, interrupt))
    })();
    let (events, interrupt) = match started {
        Ok(started) => started,
        Err(error) => {
            eprintln!("serve-control: {error}");
            return ExitCode::from(control::EXIT_PRELOAD);
        }
    };
    let control = control::Control {
        data_root,
        server: env!("D2_SERVER_REVISION").to_owned(),
        debug_commands,
    };
    let input = Box::new(io::BufReader::new(io::stdin()));
    ExitCode::from(control::run_with_options(
        control,
        events,
        input,
        &interrupt,
        shared_stash,
        realm_proof,
    ))
}

/// Both TCP/IP hosts select the same data and protocol for the life of the process.
#[derive(Default)]
struct TcpipDataOptions {
    dir: Option<PathBuf>,
    kind: Option<DataKind>,
    mod_dir: Option<PathBuf>,
    native: bool,
    shared_stash: bool,
    explicit_legacy: bool,
}

impl TcpipDataOptions {
    fn parse_option(
        &mut self,
        arg: &OsStr,
        args: &mut impl Iterator<Item = OsString>,
    ) -> Result<bool, Box<dyn Error>> {
        match arg.to_str() {
            Some("--d2r") if self.native => return Err("--d2r may only be specified once".into()),
            Some("--d2r") => self.native = true,
            Some("--shared-stash") if self.shared_stash => {
                return Err("--shared-stash may only be specified once".into());
            }
            Some("--shared-stash") => self.shared_stash = true,
            Some("--data-dir") => {
                self.dir = Some(PathBuf::from(args.next().ok_or("missing value for --data-dir")?));
            }
            Some("--data") => {
                let kind = data_kind_option(args.next())?;
                // Repeated --data keeps its last value, but cannot hide a native conflict.
                self.explicit_legacy |= kind == DataKind::Legacy;
                self.kind = Some(kind);
            }
            Some("--mod-dir" | "--config-dir") => {
                self.mod_dir = Some(PathBuf::from(args.next().ok_or("missing table override path")?));
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn resolve(self, unverified_build: bool) -> Result<DataRoot, Box<dyn Error>> {
        if self.shared_stash && !self.native {
            return Err("--shared-stash requires --d2r".into());
        }
        if self.native {
            if self.explicit_legacy {
                return Err("--d2r cannot be combined with --data legacy".into());
            }
            if self.mod_dir.is_some() {
                return Err("--d2r cannot be combined with --mod-dir or --config-dir".into());
            }
            if unverified_build {
                return Err("--d2r cannot be combined with --d2r-unverified-build".into());
            }
            return Ok(DataRoot::from_options(Some(DataKind::D2rNative), self.dir)?);
        }
        Ok(DataRoot::from_options(self.kind, self.dir)?
            .with_mod_dir(self.mod_dir)
            .with_unverified_build(unverified_build))
    }
}

fn parse_control_config(
    mut args: impl Iterator<Item = OsString>,
) -> Result<(DataRoot, bool, bool, RealmProofCliOptions), Box<dyn Error>> {
    let mut data = TcpipDataOptions::default();
    let mut realm_proof = RealmProofCliOptions::default();
    let mut unverified_build = false;
    let mut debug_commands = false;
    while let Some(arg) = args.next() {
        if data.parse_option(&arg, &mut args)? || realm_proof.parse_option(&arg, &mut args, false)? {
            continue;
        }
        match arg.to_str() {
            Some("--d2r-unverified-build") => unverified_build = true,
            Some("--debug-commands") => debug_commands = true,
            _ => return Err(format!("invalid serve-control option {arg:?}").into()),
        }
    }
    let shared_stash = data.shared_stash;
    Ok((data.resolve(unverified_build)?, debug_commands, shared_stash, realm_proof))
}

/// The event lines of serve-control get standard output to themselves: the process keeps a
/// copy of it for them and points its own standard output at standard error, where every
/// other line it prints goes.
mod event_output {
    use std::io::{self, Write};

    #[cfg(unix)]
    pub(super) fn take() -> io::Result<Box<dyn Write + Send>> {
        use std::os::fd::AsFd;
        io::stdout().flush()?;
        let events = io::stdout().as_fd().try_clone_to_owned()?;
        rustix::stdio::dup2_stdout(io::stderr().as_fd())?;
        Ok(Box::new(std::fs::File::from(events)))
    }

    #[cfg(windows)]
    pub(super) fn take() -> io::Result<Box<dyn Write + Send>> {
        use std::os::windows::io::{AsHandle, AsRawHandle};
        use windows_sys::Win32::{
            Foundation::FALSE,
            System::Console::{STD_OUTPUT_HANDLE, SetStdHandle},
        };
        io::stdout().flush()?;
        let events = io::stdout().as_handle().try_clone_to_owned()?;
        // SAFETY: the standard error handle stays open for the life of the process, and the
        // standard library looks up the standard output handle on each write.
        if unsafe { SetStdHandle(STD_OUTPUT_HANDLE, io::stderr().as_raw_handle()) } == FALSE {
            return Err(io::Error::last_os_error());
        }
        Ok(Box::new(std::fs::File::from(events)))
    }
}

/// Runs the host stop when the console window closes or the user logs off or shuts down.
///
/// The system ends a console process a few seconds after these events, or as soon as every console
/// handler returns. The handler here asks the host to stop and then keeps the event pending, so the
/// process lives until `main` returns with its own status or the system's grace period runs out.
#[cfg(windows)]
mod console_close {
    use std::{io::Write as _, sync::OnceLock, time::Duration};

    use d2_server::host::StopHandle;
    use windows_sys::{
        core::BOOL,
        Win32::{
            Foundation::{FALSE, TRUE},
            System::Console::{
                CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT, SetConsoleCtrlHandler,
            },
        },
    };

    static STOP: OnceLock<StopHandle> = OnceLock::new();

    /// Longer than any grace period the system gives a console process for these events.
    const HOLD: Duration = Duration::from_secs(30);

    pub(super) fn install(stop: StopHandle) -> std::io::Result<()> {
        if STOP.set(stop).is_err() {
            return Ok(());
        }
        // Handlers added later run first, so Ctrl-C and Ctrl-Break, which this one passes on,
        // still reach the interrupt handler installed before it.
        // SAFETY: `handler` is a valid handler routine for the life of the process.
        if unsafe { SetConsoleCtrlHandler(Some(handler), TRUE) } == FALSE {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    unsafe extern "system" fn handler(event: u32) -> BOOL {
        if !matches!(event, CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT) {
            return FALSE;
        }
        let Some(stop) = STOP.get() else { return FALSE };
        let _ = writeln!(std::io::stderr(), "stopping: saving every player's character");
        stop.request_stop();
        std::thread::sleep(HOLD);
        TRUE
    }
}

fn parse_tcpip_config(
    mut args: impl Iterator<Item = OsString>,
) -> Result<(tcpip::Config, bool, bool, RealmProofCliOptions), Box<dyn Error>> {
    const DEFAULT_PORT: u16 = d2_gs::open_game::GAME_PORT;
    let mut data = TcpipDataOptions::default();
    let mut realm_proof = RealmProofCliOptions::default();
    let mut listen = None;
    let mut seats = multi_peer::MAX_REALM_SEATS;
    let mut game_seed = None;
    let mut game_name: Option<String> = None;
    let mut difficulty = None;
    let mut edition = None;
    let mut terror_zones = None;
    let mut hardcore = false;
    let mut classic = false;
    let mut exit_on_input_end = false;
    while let Some(arg) = args.next() {
        if data.parse_option(&arg, &mut args)? || realm_proof.parse_option(&arg, &mut args, false)? {
            continue;
        }
        match arg.to_str() {
            Some("--d2r-unverified-build") => {
                return Err("serve-tcpip does not support --d2r-unverified-build".into());
            }
            Some("--exit-on-input-end") => {
                exit_on_input_end = true;
                continue;
            }
            Some("--hardcore") => {
                hardcore = true;
                continue;
            }
            Some("--classic") => {
                classic = true;
                continue;
            }
            _ => {}
        }
        let value = args.next().ok_or_else(|| format!("missing value for {arg:?}"))?;
        let text = || value.to_str().ok_or("expected a UTF-8 option value");
        match arg.to_str() {
            Some("-ip") => {
                let address = text()?;
                listen = Some(match address.parse::<SocketAddr>() {
                    Ok(address) => address,
                    Err(_) => SocketAddr::new(
                        address
                            .parse()
                            .map_err(|_| format!("-ip expects ADDR or ADDR:PORT, got {address:?}"))?,
                        DEFAULT_PORT,
                    ),
                });
            }
            Some("--seats") => {
                seats = text()?.parse::<usize>()?;
                if !(1..=multi_peer::MAX_REALM_SEATS).contains(&seats) {
                    return Err(format!(
                        "--seats requires 1 through {}",
                        multi_peer::MAX_REALM_SEATS
                    )
                    .into());
                }
            }
            Some("--game-seed") => {
                let seed: u32 = text()?.parse()?;
                if seed == u32::MAX {
                    return Err("--game-seed 4294967295 is the clock sentinel".into());
                }
                game_seed = Some(seed);
            }
            Some("--game-name") => {
                let name = text()?;
                if name.is_empty()
                    || name.len() > 15
                    || !name.bytes().all(|byte| byte.is_ascii_graphic() || byte == b' ')
                {
                    return Err("--game-name requires 1 to 15 printable ASCII bytes".into());
                }
                game_name = Some(name.to_owned());
            }
            Some("--difficulty") => {
                difficulty = Some(match text()? {
                    "normal" => 0,
                    "nightmare" => 1,
                    "hell" => 2,
                    _ => return Err("--difficulty requires normal, nightmare or hell".into()),
                });
            }
            Some("--edition") => {
                if edition.is_some() {
                    return Err("--edition may only be specified once".into());
                }
                edition = Some(match text()? {
                    "1" | "classic" => 1,
                    "2" | "expansion" => 2,
                    "3" | "rotw" => 3,
                    _ => return Err("--edition requires 1/classic, 2/expansion or 3/rotw".into()),
                });
            }
            Some("--terror-zones") => {
                if terror_zones.is_some() {
                    return Err("--terror-zones may only be specified once".into());
                }
                terror_zones = Some(match text()? {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--terror-zones requires on or off".into()),
                });
            }
            _ => return Err(format!("invalid serve-tcpip option {arg:?}").into()),
        }
    }
    if edition.is_some() && (!data.native || game_name.is_none()) {
        return Err("--edition requires --d2r and --game-name".into());
    }
    if matches!(edition, Some(2 | 3)) && classic {
        return Err("--edition 2/3 cannot be combined with --classic".into());
    }
    if terror_zones.is_some() && (!data.native || game_name.is_none()) {
        return Err("--terror-zones requires --d2r and --game-name".into());
    }
    let resolved_edition = if data.native {
        edition.unwrap_or(if classic { 1 } else { 3 })
    } else if classic {
        1
    } else {
        3
    };
    let expansion = if data.native { resolved_edition != 1 } else { !classic };
    let hosted = match game_name {
        Some(name) => Some(tcpip::HostedGame {
            name: name.into_bytes(),
            difficulty: difficulty.unwrap_or(0),
            expansion,
            hardcore,
            edition: resolved_edition,
            terror_zones: terror_zones.unwrap_or(true),
            terror_creator: None,
        }),
        None if difficulty.is_some() || hardcore || classic => {
            return Err("--difficulty, --hardcore and --classic require --game-name".into());
        }
        None => None,
    };
    let shared_stash = data.shared_stash;
    let config = tcpip::Config {
        data_root: data.resolve(false)?,
        listen: listen.ok_or("serve-tcpip requires -ip ADDR[:PORT]")?,
        seats,
        game_seed,
        hosted,
    };
    Ok((config, exit_on_input_end, shared_stash, realm_proof))
}

fn serve_realm(args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    let (config, shared_stash, realm_proof_opts) = parse_realm_options(args)?;
    let realm_proof = realm_proof_opts.build(false)?;
    realm::serve_with_options(config, shared_stash, realm_proof)?;
    Ok(())
}

#[cfg(test)]
fn parse_realm_config(args: impl Iterator<Item = OsString>) -> Result<realm::Config, Box<dyn Error>> {
    parse_realm_options(args).map(|(config, _, _)| config)
}

fn parse_realm_options(
    mut args: impl Iterator<Item = OsString>,
) -> Result<(realm::Config, bool, RealmProofCliOptions), Box<dyn Error>> {
    let mut data_dir = None;
    let mut data_kind = None;
    let mut native = false;
    let mut shared_stash = false;
    let mut realm_proof = RealmProofCliOptions::default();
    let mut mod_dir = None;
    let mut store_addr = None;
    let mut listen = SocketAddr::from(([127, 0, 0, 1], 4000));
    let mut advertised = None;
    let mut gsid = None;
    let mut game_id = None;
    let mut game_count = NonZeroU16::MIN;
    let mut public_d2gs_games = BTreeMap::new();
    let mut game_slots = 1;
    let mut soj_threshold = None;
    let mut seats = 1;
    let mut compression = Compression::Raw;
    let mut write_saves = false;
    let mut exit_after = None;
    let mut exit_on_input_end = false;
    let mut live_world = false;
    let mut admission_probe = false;
    let mut game_seed = None;
    while let Some(arg) = args.next() {
        if realm_proof.parse_option(&arg, &mut args, true)? {
            continue;
        }
        if arg == "--shared-stash" {
            if shared_stash {
                return Err("serve-realm accepts --shared-stash only once".into());
            }
            shared_stash = true;
            continue;
        }
        if arg == "--d2r" {
            if native {
                return Err("serve-realm accepts --d2r only once".into());
            }
            native = true;
            continue;
        }
        if arg == "--d2r-unverified-build" {
            return Err("serve-realm does not support --d2r-unverified-build".into());
        }
        if arg == "--huffman" {
            compression = Compression::Huffman;
            continue;
        }
        if arg == "--live-world" {
            live_world = true;
            continue;
        }
        if arg == "--admission-probe" {
            admission_probe = true;
            continue;
        }
        if arg == "--write-saves" {
            if write_saves {
                return Err("serve-realm accepts --write-saves only once".into());
            }
            write_saves = true;
            continue;
        }
        if arg == "--exit-on-input-end" {
            exit_on_input_end = true;
            continue;
        }
        let value = args.next().ok_or_else(|| format!("missing value for {arg:?}"))?;
        let text = || value.to_str().ok_or("expected a UTF-8 option value");
        match arg.to_str() {
            Some("--data-dir") => data_dir = Some(PathBuf::from(value)),
            Some("--data") => data_kind = Some(data_kind_option(Some(value))?),
            Some("--mod-dir" | "--config-dir") => mod_dir = Some(PathBuf::from(value)),
            Some("--store") => store_addr = Some(text()?.parse()?),
            Some("--listen") => listen = text()?.parse()?,
            Some("--advertise") => advertised = Some(text()?.parse()?),
            Some("--gsid") => gsid = Some(text()?.parse()?),
            Some("--game-id") => game_id = Some(text()?.parse()?),
            Some("--game-count") => game_count = text()?.parse()?,
            // Use the supplied game seed in place of the clock.
            Some("--game-seed") => {
                let seed: u32 = text()?.parse()?;
                if seed == u32::MAX {
                    return Err("--game-seed 4294967295 is the clock sentinel".into());
                }
                game_seed = Some(seed);
            }
            Some("--public-d2gs-game") => {
                const OPTION: &str = "--public-d2gs-game";
                let id = prepared_number(Some(value), OPTION, "ID")?;
                let name = args
                    .next()
                    .ok_or("--public-d2gs-game requires NAME")?
                    .into_string()
                    .map_err(|_| "--public-d2gs-game requires a UTF-8 NAME")?;
                let Entry::Vacant(entry) = public_d2gs_games.entry(id) else {
                    return Err(format!("--public-d2gs-game repeats ID {id}").into());
                };
                entry.insert(name);
            }
            Some("--soj-threshold") => soj_threshold = Some(text()?.parse::<std::num::NonZeroU32>()?),
            Some("--game-slots") => game_slots = text()?.parse::<usize>()?,
            Some("--seats") => {
                seats = text()?.parse::<usize>()?;
                if !(1..=multi_peer::MAX_REALM_SEATS).contains(&seats) {
                    return Err(format!(
                        "--seats requires 1 through {}",
                        multi_peer::MAX_REALM_SEATS
                    )
                    .into());
                }
            }
            Some("--exit-after") => {
                exit_after = Some(Duration::from_secs(text()?.parse::<std::num::NonZeroU64>()?.get()));
            }
            _ => return Err(format!("invalid serve-realm option {arg:?}").into()),
        }
    }
    if shared_stash && !native {
        return Err("--shared-stash requires --d2r".into());
    }
    if shared_stash && !write_saves {
        return Err("--shared-stash requires --write-saves on serve-realm".into());
    }
    if live_world && admission_probe {
        return Err("--admission-probe cannot be combined with --live-world".into());
    }
    // The live world is the default; --live-world names it explicitly.
    let live_world = !admission_probe;
    let max_slots = if live_world {
        realm::MAX_LIVE_GAME_SLOTS
    } else {
        realm::MAX_GAME_SLOTS
    };
    if !(1..=max_slots).contains(&game_slots) {
        return Err(format!("--game-slots requires 1 through {max_slots}").into());
    }
    let data_dir = data_dir.ok_or("serve-realm requires --data-dir PATH");
    let data_root = if native {
        if admission_probe {
            return Err("--d2r cannot be combined with --admission-probe".into());
        }
        if data_kind.is_some() {
            return Err("--d2r cannot be combined with --data on serve-realm".into());
        }
        if mod_dir.is_some() {
            return Err("--d2r cannot be combined with --mod-dir or --config-dir".into());
        }
        let data_dir = data_dir?;
        if data_dir.as_os_str().is_empty() {
            return Err("--data-dir requires a nonempty path".into());
        }
        DataRoot::native_d2r(data_dir)
    } else {
        if data_kind == Some(DataKind::D2r) {
            return Err("serve-realm cannot use --data d2r: the realm store does not record the data layout of a character".into());
        }
        DataRoot::legacy(data_dir?).with_mod_dir(mod_dir)
    };
    let config = realm::Config {
        data_root,
        store_addr: store_addr.ok_or("serve-realm requires --store ADDR")?,
        listen,
        advertised,
        gsid: gsid.ok_or("serve-realm requires --gsid N")?,
        game_id: game_id.ok_or("serve-realm requires --game-id N")?,
        game_count,
        public_d2gs_games,
        game_slots,
        soj_threshold,
        seats,
        compression,
        write_saves,
        labels: include_str!("realm/registration-labels.txt").into(),
        exit_after,
        exit_on_input_end,
        live_world,
        game_seed,
    };
    Ok((config, shared_stash, realm_proof))
}



#[cfg(test)]
mod tests {
    mod d2r_native_cli_tests;
    mod latch_sound_cli_tests;
    use super::serve_application;
    use std::ffi::OsString;

    #[test]
    fn host_modes_share_data_path_and_table_selection() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("Game Files");
        std::fs::create_dir(&base).unwrap();
        std::fs::write(base.join(".build.info"), "").unwrap();
        let path = base.as_os_str();
        let (control, _, _, _) = super::parse_control_config(
            ["--config-dir".into(), "tables".into(), "--data-dir".into(), path.to_owned()].into_iter(),
        ).unwrap();
        assert_eq!(control.kind, super::DataKind::D2r);
        assert_eq!(control.mod_dir.as_deref(), Some(std::path::Path::new("tables")));
        let (tcpip, _, _, _) = super::parse_tcpip_config(
            ["-ip".into(), "127.0.0.1".into(), "--data-dir".into(), path.to_owned(),
             "--mod-dir".into(), "tables".into()].into_iter(),
        ).unwrap();
        assert_eq!(tcpip.data_root, control);
        assert!(super::parse_control_config(["--data", "legacy"].map(OsString::from).into_iter()).is_err());
    }

    // Both tests pair the numeric encounter options and omit the ticket so
    // valid combinations stop before archive I/O.
    const PAIRED_ACTOR_ARGS: [&str; 4] = [
        "--peer-save second.d2s",
        "--prepared-room 4 0 0 4 1 17 23 89 117 128 \
         --prepared-peer-entry 94 117 \
         --prepared-act 2166572391 4275878552 3 61 1",
        "--prepared-room-rect 0 0 1 1 --prepared-room-rect 1 0 1 1 \
         --prepared-room-rect 2 0 1 1 --prepared-room-rect 3 0 1 1",
        "--prepared-encounter 88 117 4 1024 4096 64 1 0",
    ];

    fn assert_error(mode: &str, groups: &[&str], expected: &str) {
        let args = groups
            .iter()
            .flat_map(|group| group.split_ascii_whitespace())
            .map(OsString::from);
        assert_eq!(
            serve_application(mode, args).unwrap_err().to_string(),
            expected,
            "{mode} {groups:?}",
        );
    }

    #[test]
    fn prepared_actor_step_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let [peer, room, partition, numeric] = PAIRED_ACTOR_ARGS;
        let target = "--prepared-target 287454020 4660 4 1 3";
        let step = "--prepared-actor-step 16 88 118";
        let malformed = [
            (
                "--prepared-actor-step",
                r#"missing value for "--prepared-actor-step""#,
            ),
            (
                "--prepared-actor-step 16",
                "--prepared-actor-step requires a valid X",
            ),
            (
                "--prepared-actor-step 16 88",
                "--prepared-actor-step requires a valid Y",
            ),
            (
                "--prepared-actor-step 0 88 118",
                "--prepared-actor-step requires a valid FRAME",
            ),
            (
                "--prepared-actor-step -1 88 118",
                "--prepared-actor-step requires a valid FRAME",
            ),
            (
                "--prepared-actor-step later 88 118",
                "--prepared-actor-step requires a valid FRAME",
            ),
            (
                "--prepared-actor-step 18446744073709551616 88 118",
                "--prepared-actor-step requires a valid FRAME",
            ),
            (
                "--prepared-actor-step 16 2147483648 118",
                "--prepared-actor-step requires a valid X",
            ),
            (
                "--prepared-actor-step 16 88 -2147483649",
                "--prepared-actor-step requires a valid Y",
            ),
        ];
        for (invalid_step, error) in malformed {
            assert_error(
                mode,
                &[peer, room, partition, numeric, target, invalid_step],
                error,
            );
        }
        assert_error(
            mode,
            &[peer, room, partition, numeric, target, step, step],
            "--prepared-actor-step may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[step],
            r#"invalid serve-counter option "--prepared-actor-step""#,
        );

        let resident = "--prepared-encounter resident 88 117 287454020 4660 4096";
        for (peer, encounter, target) in [
            ("", numeric, target),
            (peer, "", target),
            (peer, numeric, ""),
            (peer, resident, target),
        ] {
            assert_error(
                mode,
                &[peer, room, partition, encounter, target, step],
                "--prepared-actor-step requires --peer-save, --prepared-target, and a numeric --prepared-encounter",
            );
        }
        assert_error(
            mode,
            &[peer, room, numeric, target, step],
            "--prepared-encounter requires --prepared-room, --prepared-act, and a complete prepared neighborhood",
        );

        // A signed destination is accepted by the parser and checked against the
        // room and wire coordinates during application preparation.
        let signed = "--prepared-actor-step 18446744073709551615 -1 118";
        for args in [
            [peer, room, partition, numeric, target, ""],
            [peer, room, partition, numeric, target, signed],
            [
                peer,
                room,
                "--prepared-neighborhood single-room",
                numeric,
                target,
                step,
            ],
        ] {
            assert_error(mode, &args, "serve-character requires --game-hash N");
        }
    }

    #[test]
    fn prepared_actor_patrol_validates_the_paired_cli_and_excludes_fixed_steps() {
        let mode = "serve-character";
        let [peer, room, partition, numeric] = PAIRED_ACTOR_ARGS;
        let target = "--prepared-target 37 2 4 1 3";
        let step = "--prepared-actor-step 16 88 118";
        let patrol = "--prepared-actor-patrol 2 3 18446744069414584322";

        for [first, second] in [[step, patrol], [patrol, step]] {
            assert_error(
                mode,
                &[peer, room, partition, numeric, target, first, second],
                "--prepared-actor-patrol cannot be combined with --prepared-actor-step",
            );
        }
        assert_error(
            mode,
            &[peer, room, partition, numeric, target, patrol, patrol],
            "--prepared-actor-patrol may only be specified once",
        );
        for (args, field) in [
            ("--prepared-actor-patrol 0 3 1", "FIRST_DELAY"),
            ("--prepared-actor-patrol 2 0 1", "PERIOD"),
            ("--prepared-actor-patrol 2 3 unknown", "SEED"),
            ("--prepared-actor-patrol 2 3 18446744073709551616", "SEED"),
        ] {
            assert_error(
                mode,
                &[peer, room, partition, numeric, target, args],
                &format!("--prepared-actor-patrol requires a valid {field}"),
            );
        }
        for (peer, encounter, target) in [
            ("", numeric, target),
            (peer, numeric, ""),
            (
                peer,
                "--prepared-encounter resident 88 117 37 2 4096",
                target,
            ),
        ] {
            assert_error(
                mode,
                &[peer, room, partition, encounter, target, patrol],
                "--prepared-actor-patrol requires --peer-save, --prepared-target, and a numeric --prepared-encounter",
            );
        }
        assert_error(
            "serve-counter",
            &[patrol],
            r#"invalid serve-counter option "--prepared-actor-patrol""#,
        );
        for latch in ["", "--prepared-latch 89 117 287454020 4660 2 2"] {
            assert_error(
                mode,
                &[peer, room, partition, numeric, target, patrol, latch],
                "serve-character requires --game-hash N",
            );
        }
    }

    #[test]
    fn prepared_actor_cue_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let [peer, room, partition, numeric] = PAIRED_ACTOR_ARGS;
        let target = "--prepared-target 37 2 4 1 3";
        let step = "--prepared-actor-step 16 88 118";
        let cue = "--prepared-actor-cue 24 4660 7 95 118 287454020 3";
        assert_error(
            mode,
            &["--prepared-actor-cue"],
            r#"missing value for "--prepared-actor-cue""#,
        );
        for (invalid, field) in [
            ("0 4660 7 95 118 287454020 3", "FRAME"),
            ("24 65536 7 95 118 287454020 3", "SKILL_ID"),
            ("24 4660 256 95 118 287454020 3", "SKILL_LEVEL"),
            ("24 4660 7 2147483648 118 287454020 3", "X"),
            ("24 4660 7 95", "Y"),
            ("24 4660 7 95 118 0 3", "MARKER_UNIT_ID"),
            ("24 4660 7 95 118 4294967296 3", "MARKER_UNIT_ID"),
            ("24 4660 7 95 118 287454020 65536", "MARKER_CLASS_ID"),
        ] {
            assert_error(
                mode,
                &["--prepared-actor-cue", invalid],
                &format!("--prepared-actor-cue requires a valid {field}"),
            );
        }
        assert_error(
            mode,
            &[cue, cue],
            "--prepared-actor-cue may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[cue],
            r#"invalid serve-counter option "--prepared-actor-cue""#,
        );

        let resident = "--prepared-encounter resident 88 117 37 2 4096";
        for (peer, encounter, target) in [
            ("", numeric, target),
            (peer, "", target),
            (peer, numeric, ""),
            (peer, resident, target),
        ] {
            assert_error(
                mode,
                &[peer, room, partition, encounter, target, cue],
                "--prepared-actor-cue requires --peer-save, --prepared-target, and a numeric --prepared-encounter",
            );
        }
        let signed_cue = "--prepared-actor-cue 24 4660 7 -1 118 287454020 3";
        for (first, second) in [(cue, ""), (step, cue), (cue, step), (signed_cue, "")] {
            assert_error(
                mode,
                &[peer, room, partition, numeric, target, first, second],
                "serve-character requires --game-hash N",
            );
        }
    }

    #[test]
    fn prepared_room_latch_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let [peer, paired_room, partition, numeric] = PAIRED_ACTOR_ARGS;
        let latch = "--prepared-latch 88 118 287454021 4660 64 2";
        assert_error(
            mode,
            &["--prepared-latch"],
            r#"missing value for "--prepared-latch""#,
        );
        for (invalid, field) in [
            ("-1 118 287454021 4660 64 2", "X"),
            ("88 65536 287454021 4660 64 2", "Y"),
            ("88 118 0 4660 64 2", "UNIT_ID"),
            ("88 118 4294967296 4660 64 2", "UNIT_ID"),
            ("88 118 287454021 65536 64 2", "CLASS_ID"),
            ("88 118 287454021 4660 0 2", "OPEN_AFTER"),
            ("88 118 287454021 4660 18446744073709551616 2", "OPEN_AFTER"),
            ("88 118 287454021 4660 64 -1", "ANIM_FRAMES"),
            ("88 118 287454021 4660 64", "ANIM_FRAMES"),
        ] {
            assert_error(
                mode,
                &["--prepared-latch", invalid],
                &format!("--prepared-latch requires a valid {field}"),
            );
        }
        assert_error(
            mode,
            &[latch, latch],
            "--prepared-latch may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[latch],
            r#"invalid serve-counter option "--prepared-latch""#,
        );

        let room = "--prepared-room 4 0 0 4 1 17 23 89 117 128";
        let entry = "--prepared-peer-entry 94 117";
        let act = "--prepared-act 2166572391 4275878552 3 61 1";
        let complete = [peer, room, entry, act, partition, latch];

        let close = "--prepared-latch-close-after 15";
        assert_error(
            mode,
            &[latch, "--prepared-latch-close-after"],
            r#"missing value for "--prepared-latch-close-after""#,
        );
        for malformed in [
            "--prepared-latch-close-after 0",
            "--prepared-latch-close-after 18446744073709551616",
        ] {
            assert_error(
                mode,
                &[latch, malformed],
                "--prepared-latch-close-after requires a valid FRAMES",
            );
        }
        assert_error(
            mode,
            &[latch, close, close],
            "--prepared-latch-close-after may only be specified once",
        );
        assert_error(
            mode,
            &[close],
            "--prepared-latch-close-after requires --prepared-latch",
        );
        assert_error(
            "serve-counter",
            &[close],
            r#"invalid serve-counter option "--prepared-latch-close-after""#,
        );
        for (first, second) in [(latch, close), (close, latch)] {
            assert_error(
                mode,
                &[peer, room, entry, act, partition, first, second],
                "serve-character requires --game-hash N",
            );
        }

        for missing in 0..complete.len() - 1 {
            let mut args = complete;
            args[missing] = "";
            assert_error(
                mode,
                &args,
                "--prepared-latch requires --peer-save, --prepared-room, --prepared-peer-entry, --prepared-act, and a complete prepared neighborhood",
            );
        }
        let single = "--prepared-neighborhood single-room";
        assert_error(
            mode,
            &[peer, paired_room, partition, single, latch],
            "--prepared-room-rect cannot be combined with --prepared-neighborhood",
        );

        let pre_archive = "serve-character requires --game-hash N";
        let zero_animation = "--prepared-latch 88 118 287454021 4660 64 0";
        for (layout, option) in [
            (partition, latch),
            (single, latch),
            (partition, zero_animation),
        ] {
            assert_error(mode, &[peer, paired_room, layout, option], pre_archive);
        }
        assert_error(
            mode,
            &[
                peer,
                paired_room,
                partition,
                latch,
                numeric,
                "--prepared-target 37 2 4 1 3",
                "--prepared-actor-step 16 88 118",
                "--prepared-actor-cue 24 4660 7 95 118 287454020 3",
            ],
            pre_archive,
        );
        assert_error(
            mode,
            &[
                peer,
                paired_room,
                partition,
                latch,
                "--prepared-encounter resident 88 117 37 2 4096",
            ],
            pre_archive,
        );
    }

    #[test]
    fn prepared_idle_status_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let option = "--prepared-idle-status 3";
        assert_error(
            mode,
            &["--prepared-idle-status"],
            r#"missing value for "--prepared-idle-status""#,
        );
        for delay in ["0", "-1", "later", "18446744073709551616"] {
            assert_error(
                mode,
                &["--prepared-idle-status", delay],
                "--prepared-idle-status requires a valid FRAMES",
            );
        }
        assert_error(
            mode,
            &[option, option],
            "--prepared-idle-status may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--prepared-idle-status""#,
        );

        let room = "--prepared-room 4 0 0 1 1 19 29 99 145 128";
        let act = "--prepared-act 2166572391 4275878552 3 61 1";
        let single = "--prepared-neighborhood single-room";
        for args in [[room, act, ""], ["", act, single], [room, "", single]] {
            let [room, act, single] = args;
            assert_error(
                mode,
                &[option, room, act, single],
                "--prepared-idle-status requires --prepared-room, --prepared-act, and --prepared-neighborhood single-room",
            );
        }
        for conflict in [
            "--peer-save second.d2s",
            "--prepared-peer-entry 99 146",
            "--save-out copy.d2s",
        ] {
            assert_error(
                mode,
                &[room, act, single, conflict, option],
                "--prepared-idle-status requires read-only single-character admission",
            );
        }
        assert_error(
            mode,
            &[room, act, "--prepared-room-rect 0 0 1 1", option],
            "--prepared-idle-status cannot be combined with --prepared-room-rect",
        );
        for conflict in [
            "--prepared-encounter 99 145 4 1024 4096 64 1 0",
            "--prepared-encounter resident 99 145 37 2 4096",
            "--prepared-target 37 2 4 1 3",
        ] {
            assert_error(
                mode,
                &[option, room, act, single, conflict],
                "--prepared-idle-status cannot be combined with --prepared-encounter or --prepared-target",
            );
        }

        // Valid layouts reach the ticket check ahead of any archive reads.
        for args in [
            [room, act, single, "", ""],
            [room, act, single, option, ""],
            [option, room, act, single, "--huffman"],
            [
                room,
                act,
                single,
                "--prepared-idle-status 18446744073709551615",
                "",
            ],
        ] {
            assert_error(mode, &args, "serve-character requires --game-hash N");
        }
    }

    #[test]
    fn paired_save_out_requires_one_path_and_prepared_pair() {
        let mode = "serve-character";
        assert_error(
            mode,
            &["--paired-save-out"],
            r#"missing value for "--paired-save-out""#,
        );
        assert_error(
            mode,
            &["--paired-save-out --huffman"],
            "--paired-save-out requires WINNER_OUT",
        );
        assert_eq!(
            serve_application(
                mode,
                ["--paired-save-out", ""].into_iter().map(OsString::from),
            )
            .unwrap_err()
            .to_string(),
            "--paired-save-out requires WINNER_OUT",
        );
        assert_error(
            mode,
            &["--paired-save-out winner.d2s --paired-save-out again.d2s"],
            "--paired-save-out may only be specified once",
        );
        for peer in ["", PAIRED_ACTOR_ARGS[0]] {
            assert_error(
                mode,
                &[peer, "--paired-save-out winner.d2s --huffman"],
                "--paired-save-out requires --peer-save and --prepared-target-loot",
            );
        }

        let args = PAIRED_ACTOR_ARGS
            .into_iter()
            .chain([
                "--prepared-target 287454020 4660 4 1 3",
                "--prepared-target-loot 1432778632 xqz 101 16 1 2 1",
            ])
            .flat_map(str::split_ascii_whitespace)
            .chain(["--paired-save-out", "Winner \u{00c9}lan.d2s", "--huffman"])
            .map(OsString::from);
        assert_eq!(
            serve_application(mode, args).unwrap_err().to_string(),
            "serve-character requires --game-hash N",
        );
    }

    #[test]
    fn prepared_target_loot_lifetime_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let option = "--prepared-target-loot-lifetime 3";
        assert_error(
            mode,
            &["--prepared-target-loot-lifetime"],
            r#"missing value for "--prepared-target-loot-lifetime""#,
        );
        for delay in ["0", "-1", "later", "18446744073709551616"] {
            assert_error(
                mode,
                &["--prepared-target-loot-lifetime", delay],
                "--prepared-target-loot-lifetime requires a valid FRAMES",
            );
        }
        assert_error(
            mode,
            &[option, option],
            "--prepared-target-loot-lifetime may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--prepared-target-loot-lifetime""#,
        );
        assert_error(
            mode,
            &[option],
            "--prepared-target-loot-lifetime requires --prepared-target-loot",
        );

        let room = "--prepared-room 4 0 0 1 1 19 29 99 146 128";
        let act = "--prepared-act 2166572391 4275878552 3 61 1";
        let single = "--prepared-neighborhood single-room";
        let encounter = "--prepared-encounter 98 145 4 256 1500 3 0 0";
        let target = "--prepared-target 287454020 4660 4 1 3";
        let loot = "--prepared-target-loot 1432778632 xqz 101 16 1 2 1";
        let output = "--save-out copy.d2s";
        for (target, output) in [("", output), (target, "")] {
            assert_error(
                mode,
                &[room, act, single, encounter, target, loot, output, option],
                "--prepared-target-loot requires --prepared-target and --save-out",
            );
        }
        for (single, encounter) in [(single, ""), ("", encounter)] {
            assert_error(
                mode,
                &[room, act, single, encounter, target, loot, output, option],
                "--prepared-target requires --prepared-encounter and --prepared-neighborhood single-room",
            );
        }
        assert_error(
            mode,
            &[
                room,
                act,
                encounter,
                target,
                loot,
                output,
                option,
                "--prepared-room-rect 0 0 1 1",
            ],
            "--prepared-target cannot be combined with --prepared-room-rect",
        );
        assert_error(
            mode,
            &[
                room,
                act,
                single,
                encounter,
                target,
                loot,
                output,
                option,
                "--peer-save second.d2s",
            ],
            "--save-out requires single-character admission without --peer-save",
        );
        let resident = "--prepared-encounter resident 98 145 37 2 4096";
        assert_error(
            mode,
            &[room, act, single, resident, target, loot, output, option],
            "--prepared-encounter resident cannot be combined with --prepared-target, --prepared-target-reward, or --prepared-target-loot",
        );

        let peer = "--peer-save second.d2s --prepared-peer-entry 99 145";
        assert_error(
            mode,
            &[room, act, single, peer, loot, option],
            "--prepared-target-loot with --peer-save requires --prepared-target",
        );
        assert_error(
            mode,
            &[room, act, single, encounter, target, peer, loot, option],
            "serve-character requires --game-hash N",
        );

        // Complete configurations reach the ticket check before opening archives.
        for (before_loot, after_loot) in [
            ("", ""),
            (option, ""),
            ("", option),
            ("", "--prepared-target-loot-lifetime 18446744073709551615"),
            (option, "--prepared-target-reward 0 42"),
        ] {
            assert_error(
                mode,
                &[
                    room,
                    act,
                    single,
                    encounter,
                    target,
                    output,
                    before_loot,
                    loot,
                    after_loot,
                ],
                "serve-character requires --game-hash N",
            );
        }
    }

    #[test]
    fn prepared_event_accounts_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let flag = "--prepared-event-accounts";
        let option = "--prepared-event-accounts AcctAlpha AcctBeta";
        assert_error(
            mode,
            &[flag],
            r#"missing value for "--prepared-event-accounts""#,
        );
        assert_error(
            mode,
            &[flag, "AcctAlpha"],
            "--prepared-event-accounts requires SECONDARY_ACCOUNT",
        );
        assert_error(
            mode,
            &[option, option],
            "--prepared-event-accounts may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--prepared-event-accounts""#,
        );
        let args = [flag, "AcctAlpha", "AcctBeta"]
            .into_iter()
            .map(OsString::from);
        assert_eq!(
            super::serve_realm(args).unwrap_err().to_string(),
            r#"invalid serve-realm option "--prepared-event-accounts""#,
        );

        for (primary, secondary) in [
            ("", "AcctBeta"),
            ("AcctAlpha", ""),
            ("0123456789abcdef", "AcctBeta"),
            ("AcctAlpha", "0123456789abcdef"),
            ("Jos\u{e9}", "AcctBeta"),
            ("AcctAlpha", "Acct\0Beta"),
            ("Acct\u{7f}Alpha", "AcctBeta"),
        ] {
            let args = [flag, primary, secondary].into_iter().map(OsString::from);
            assert_eq!(
                serve_application(mode, args).unwrap_err().to_string(),
                "prepared event accounts must contain 1 to 15 printable ASCII bytes",
                "accounts {primary:?} {secondary:?}",
            );
        }

        let [peer, paired_room, partition, _] = PAIRED_ACTOR_ARGS;
        let room = "--prepared-room 4 0 0 4 1 17 23 89 117 128";
        let entry = "--prepared-peer-entry 94 117";
        let act = "--prepared-act 2166572391 4275878552 3 61 1";
        let complete = [peer, room, entry, act, partition, option];
        for missing in 0..complete.len() - 1 {
            let mut args = complete;
            args[missing] = "";
            assert_error(
                mode,
                &args,
                "--prepared-event-accounts requires --peer-save, --prepared-room, --prepared-peer-entry, --prepared-act, and a complete prepared neighborhood",
            );
        }
        let single = "--prepared-neighborhood single-room";
        assert_error(
            mode,
            &[peer, paired_room, partition, single, option],
            "--prepared-room-rect cannot be combined with --prepared-neighborhood",
        );

        // Complete configurations reach the ticket check before opening archives.
        let pre_archive = "serve-character requires --game-hash N";
        for (layout, option) in [
            (partition, ""),
            (partition, option),
            (single, option),
            (
                partition,
                "--prepared-event-accounts AcctAlpha AcctAlpha",
            ),
        ] {
            assert_error(mode, &[peer, paired_room, layout, option], pre_archive);
        }
        let args = [peer, paired_room, partition]
            .into_iter()
            .flat_map(str::split_ascii_whitespace)
            .chain([flag, "A", "Secondary Seat!"])
            .map(OsString::from);
        assert_eq!(
            serve_application(mode, args).unwrap_err().to_string(),
            pre_archive,
        );
    }

    #[test]
    fn prepared_resident_state_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let flag = "--prepared-resident-state";
        let option = "--prepared-resident-state 2 6 2";
        assert_error(
            mode,
            &[flag],
            r#"missing value for "--prepared-resident-state""#,
        );
        for (invalid, field) in [
            ("2", "ON_AFTER"),
            ("2 6", "ACTIVE_FRAMES"),
            ("-1 6 2", "STATE_ID"),
            ("256 6 2", "STATE_ID"),
            ("2 0 2", "ON_AFTER"),
            ("2 -1 2", "ON_AFTER"),
            ("2 18446744073709551616 2", "ON_AFTER"),
            ("2 6 0", "ACTIVE_FRAMES"),
            ("2 6 -1", "ACTIVE_FRAMES"),
            ("2 6 18446744073709551616", "ACTIVE_FRAMES"),
        ] {
            assert_error(
                mode,
                &[flag, invalid],
                &format!("--prepared-resident-state requires a valid {field}"),
            );
        }
        assert_error(
            mode,
            &[flag, "255 6 2"],
            "prepared resident state ID 255 is reserved",
        );
        assert_error(
            mode,
            &[option, option],
            "--prepared-resident-state may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--prepared-resident-state""#,
        );
        let [peer, room, partition, numeric] = PAIRED_ACTOR_ARGS;
        let target = "--prepared-target 287454020 4660 4 1 3";
        for (encounter, target) in [("", ""), (numeric, target)] {
            assert_error(
                mode,
                &[peer, room, partition, encounter, target, option],
                "--prepared-resident-state requires --prepared-encounter resident",
            );
        }

        let resident = "--prepared-encounter resident 88 117 287454020 4660 4096";
        assert_error(
            mode,
            &[room, partition, resident, option],
            "--prepared-encounter resident requires --peer-save",
        );
        assert_error(
            mode,
            &[peer, room, resident, option],
            "--prepared-encounter requires --prepared-room, --prepared-act, and a complete prepared neighborhood",
        );
        let without_peer_entry = "--prepared-room 4 0 0 4 1 17 23 89 117 128 \
                                  --prepared-act 2166572391 4275878552 3 61 1";
        assert_error(
            mode,
            &[peer, without_peer_entry, partition, resident, option],
            "--prepared-room with --peer-save requires --prepared-peer-entry",
        );

        // Complete configurations reach the ticket check before opening archives.
        let pre_archive = "serve-character requires --game-hash N";
        for (layout, before, after) in [
            (partition, "", ""),
            (partition, option, ""),
            (partition, "", option),
            (
                "--prepared-neighborhood single-room",
                "",
                "--prepared-resident-state 0 1 1",
            ),
            (
                partition,
                "",
                "--prepared-resident-state 254 18446744073709551615 18446744073709551615",
            ),
        ] {
            assert_error(
                mode,
                &[peer, room, layout, before, resident, after],
                pre_archive,
            );
        }
        assert_error(
            mode,
            &[
                peer,
                room,
                partition,
                resident,
                option,
                "--prepared-latch 88 118 287454021 4660 64 2",
                "--prepared-event-accounts AcctAlpha AcctBeta",
            ],
            pre_archive,
        );
    }

    #[test]
    fn prepared_resident_state_stat_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let flag = "--prepared-resident-state-stat";
        let option = "--prepared-resident-state-stat 12 0 3";
        assert_error(
            mode,
            &[flag],
            r#"missing value for "--prepared-resident-state-stat""#,
        );
        for (invalid, field) in [
            ("12", "PARAM"),
            ("12 0", "VALUE"),
            ("-1 0 0", "STAT_ID"),
            ("65536 0 0", "STAT_ID"),
            ("12 -1 0", "PARAM"),
            ("12 4294967296 0", "PARAM"),
            ("12 0 -9223372036854775809", "VALUE"),
            ("12 0 9223372036854775808", "VALUE"),
        ] {
            assert_error(
                mode,
                &[flag, invalid],
                &format!("--prepared-resident-state-stat requires a valid {field}"),
            );
        }
        for args in ["511 0 0", "65535 0 0"] {
            assert_error(
                mode,
                &[flag, args],
                "prepared resident state stat ID must be below 511",
            );
        }
        assert_error(
            mode,
            &[option, option],
            "--prepared-resident-state-stat may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--prepared-resident-state-stat""#,
        );

        let [peer, room, partition, _] = PAIRED_ACTOR_ARGS;
        let resident = "--prepared-encounter resident 88 117 287454020 4660 4096";
        let state = "--prepared-resident-state 42 8 8";
        assert_error(
            mode,
            &[peer, room, partition, resident, option],
            "--prepared-resident-state-stat requires --prepared-resident-state",
        );
        assert_error(
            mode,
            &[peer, room, partition, state, option],
            "--prepared-resident-state requires --prepared-encounter resident",
        );
        assert_error(
            mode,
            &[peer, room, resident, state, option],
            "--prepared-encounter requires --prepared-room, --prepared-act, and a complete prepared neighborhood",
        );

        // Complete configurations reach the ticket check. Loaded stat widths
        // and signedness are checked later in prepared application startup.
        let pre_archive = "serve-character requires --game-hash N";
        for (before_state, after_state) in [
            ("", ""),
            (option, ""),
            ("", option),
            ("", "--prepared-resident-state-stat 0 0 9223372036854775807"),
            (
                "",
                "--prepared-resident-state-stat 510 4294967295 -9223372036854775808",
            ),
        ] {
            assert_error(
                mode,
                &[
                    peer,
                    room,
                    partition,
                    resident,
                    before_state,
                    state,
                    after_state,
                ],
                pre_archive,
            );
        }
        assert_error(
            mode,
            &[
                peer,
                room,
                partition,
                resident,
                state,
                option,
                "--prepared-latch 88 118 287454021 4660 64 2",
                "--prepared-event-accounts AcctAlpha AcctBeta",
            ],
            pre_archive,
        );
    }

    #[test]
    fn initialize_fresh_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let flag = "--initialize-fresh";
        let option = "--initialize-fresh template.d2s";
        assert_error(mode, &[flag], r#"missing value for "--initialize-fresh""#);
        let args = [flag, ""].into_iter().map(OsString::from);
        assert_eq!(
            serve_application(mode, args).unwrap_err().to_string(),
            "--initialize-fresh requires a template path",
        );
        assert_error(
            mode,
            &[option, option],
            "--initialize-fresh may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--initialize-fresh""#,
        );
        let args = [flag, "template.d2s"].into_iter().map(OsString::from);
        assert_eq!(
            super::serve_realm(args).unwrap_err().to_string(),
            r#"invalid serve-realm option "--initialize-fresh""#,
        );

        let source = "--save fresh.d2s";
        let output = "--save-out copy.d2s";
        for (source, output) in [("", ""), (source, ""), ("", output)] {
            assert_error(
                mode,
                &[option, source, output],
                "--initialize-fresh requires --save FRESH and --save-out OUT",
            );
        }
        for conflict in ["--peer-save p.d2s", "--prepared-peer-entry 99 146"] {
            assert_error(
                mode,
                &[source, output, conflict, option],
                "--initialize-fresh requires single-character admission",
            );
        }
        let room = "--prepared-room 4 0 0 1 1 19 29 99 145 128";
        let act = "--prepared-act 2166572391 4275878552 3 61 1";
        let single = "--prepared-neighborhood single-room";
        assert_error(
            mode,
            &[
                source,
                output,
                option,
                room,
                act,
                "--prepared-room-rect 0 0 1 1",
            ],
            "--initialize-fresh cannot be combined with --prepared-room-rect",
        );
        for conflict in [
            "--prepared-encounter 98 145 4 256 1500 3 0 0",
            "--prepared-encounter resident 98 145 37 2 4096",
            "--prepared-target 37 2 4 1 3",
        ] {
            assert_error(
                mode,
                &[source, output, option, room, act, single, conflict],
                "--initialize-fresh cannot be combined with --prepared-encounter or --prepared-target",
            );
        }
        assert_error(
            mode,
            &[
                source,
                output,
                room,
                act,
                single,
                "--prepared-idle-status 3",
                option,
            ],
            "--initialize-fresh cannot be combined with --prepared-idle-status",
        );
        assert_error(
            mode,
            &[source, output, option, single],
            "--prepared-neighborhood requires --prepared-room and --prepared-act",
        );

        // Complete configurations reach the ticket check before opening archives.
        let pre_archive = "serve-character requires --game-hash N";
        for args in [
            [source, output, "", "", "", ""],
            [source, output, room, act, single, ""],
            [source, option, output, "", "", ""],
            [option, source, output, room, "", ""],
            [source, output, room, act, single, option],
            [source, output, option, "--huffman", "", ""],
        ] {
            assert_error(mode, &args, pre_archive);
        }
        let args = [source, output]
            .into_iter()
            .flat_map(str::split_ascii_whitespace)
            .chain([flag, "fixture paths/template file.d2s"])
            .map(OsString::from);
        assert_eq!(
            serve_application(mode, args).unwrap_err().to_string(),
            pre_archive,
        );
    }

    #[test]
    fn prepared_actor_cue_marker_lifetime_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let flag = "--prepared-actor-cue-marker-lifetime";
        let option = "--prepared-actor-cue-marker-lifetime 3";
        assert_error(
            mode,
            &[flag],
            r#"missing value for "--prepared-actor-cue-marker-lifetime""#,
        );
        for delay in ["0", "-1", "later", "18446744073709551616"] {
            assert_error(
                mode,
                &[flag, delay],
                "--prepared-actor-cue-marker-lifetime requires a valid FRAMES",
            );
        }
        assert_error(
            mode,
            &[option, option],
            "--prepared-actor-cue-marker-lifetime may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--prepared-actor-cue-marker-lifetime""#,
        );

        let [peer, room, partition, numeric] = PAIRED_ACTOR_ARGS;
        let target = "--prepared-target 37 2 4 1 3";
        let cue = "--prepared-actor-cue 24 4660 7 95 118 287454020 3";
        assert_error(
            mode,
            &[peer, room, partition, numeric, target, option],
            "--prepared-actor-cue-marker-lifetime requires --prepared-actor-cue",
        );
        let resident = "--prepared-encounter resident 88 117 37 2 4096";
        for (peer, encounter, target) in [
            ("", numeric, target),
            (peer, "", target),
            (peer, numeric, ""),
            (peer, resident, target),
        ] {
            assert_error(
                mode,
                &[peer, room, partition, encounter, target, cue, option],
                "--prepared-actor-cue requires --peer-save, --prepared-target, and a numeric --prepared-encounter",
            );
        }
        assert_error(
            mode,
            &[peer, room, numeric, target, cue, option],
            "--prepared-encounter requires --prepared-room, --prepared-act, and a complete prepared neighborhood",
        );
        let without_peer_entry = "--prepared-room 4 0 0 4 1 17 23 89 117 128 \
                                  --prepared-act 2166572391 4275878552 3 61 1";
        assert_error(
            mode,
            &[
                peer,
                without_peer_entry,
                partition,
                numeric,
                target,
                cue,
                option,
            ],
            "--prepared-room with --peer-save requires --prepared-peer-entry",
        );

        // Complete configurations reach the ticket check before opening archives.
        let pre_archive = "serve-character requires --game-hash N";
        for (before_cue, after_cue) in [
            ("", ""),
            (option, ""),
            ("", option),
            (
                "",
                "--prepared-actor-cue-marker-lifetime 18446744073709551615",
            ),
        ] {
            assert_error(
                mode,
                &[
                    peer, room, partition, numeric, target, before_cue, cue, after_cue,
                ],
                pre_archive,
            );
        }
        assert_error(
            mode,
            &[
                peer,
                room,
                partition,
                numeric,
                target,
                "--prepared-actor-step 16 88 118",
                cue,
                option,
                "--prepared-latch 88 118 287454021 4660 64 2",
            ],
            pre_archive,
        );
    }

    #[test]
    fn prepared_companion_requires_one_explicit_prepared_pair_descriptor() {
        let mode = "serve-character";
        let flag = "--prepared-companion";
        let option = "--prepared-companion secondary 287454020 291 528 4660 89 118 17767";
        assert_error(
            mode,
            &[flag, "other 287454020 291 528 4660 89 118 17767"],
            "--prepared-companion owner must be primary or secondary",
        );
        assert_error(
            mode,
            &[flag, "primary 4294967296"],
            "--prepared-companion requires a valid SEED",
        );
        assert_error(
            mode,
            &[flag, "primary 287454020 291 528 4660 89 118 65536"],
            "--prepared-companion requires a valid STRING_ID",
        );
        assert_error(
            mode,
            &[option, option],
            "--prepared-companion may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--prepared-companion""#,
        );
        assert_error(
            mode,
            &[option],
            "--prepared-companion requires --peer-save, --prepared-room, --prepared-peer-entry, --prepared-act, and a complete prepared neighborhood",
        );
        assert_error(
            mode,
            &[
                "--peer-save sibling.d2s",
                "--prepared-room 4 0 0 1 1 17 23 87 118 128",
                "--prepared-peer-entry 88 119",
                "--prepared-act 2166572391 4275878552 3 61 1",
                "--prepared-neighborhood single-room",
                option,
            ],
            "serve-character requires --game-hash N",
        );
    }

    #[test]
    fn prepared_act_transition_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let flag = "--prepared-act-transition";
        let option = "--prepared-act-transition 24 4 258 0";
        assert_error(
            mode,
            &[flag],
            r#"missing value for "--prepared-act-transition""#,
        );
        for (invalid, field) in [
            ("0 1 1 0", "FRAME"),
            ("-1 1 1 0", "FRAME"),
            ("18446744073709551616 1 1 0", "FRAME"),
            ("1", "CYCLE"),
            ("1 1", "TICKS"),
            ("1 2147483648 1 0", "CYCLE"),
            ("1 1 2147483648 0", "TICKS"),
        ] {
            assert_error(
                mode,
                &[flag, invalid],
                &format!("--prepared-act-transition requires a valid {field}"),
            );
        }
        for args in ["1 1 1", "1 1 1 2", "1 1 1 true", "1 1 1 +1", "1 1 1 01"] {
            assert_error(
                mode,
                &[flag, args],
                "--prepared-act-transition ECLIPSE must be 0 or 1",
            );
        }
        for args in ["1 -1 1 0", "1 6 1 0", "1 1 -1 0"] {
            assert_error(
                mode,
                &[flag, args],
                "prepared act transition requires a cycle from 0 to 5 and nonnegative ticks",
            );
        }
        assert_error(
            mode,
            &[option, option],
            "--prepared-act-transition may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--prepared-act-transition""#,
        );
        let args = [flag, "24", "4", "258", "0"]
            .into_iter()
            .map(OsString::from);
        assert_eq!(
            super::serve_realm(args).unwrap_err().to_string(),
            r#"invalid serve-realm option "--prepared-act-transition""#,
        );

        let [peer, room, partition, _] = PAIRED_ACTOR_ARGS;
        let room_spec = "--prepared-room 4 0 0 4 1 17 23 89 117 128";
        let entry = "--prepared-peer-entry 94 117";
        let act = "--prepared-act 2166572391 4275878552 3 61 1";
        let complete = [peer, room_spec, entry, act, partition, option];
        for missing in 0..complete.len() - 1 {
            let mut args = complete;
            args[missing] = "";
            assert_error(
                mode,
                &args,
                "--prepared-act-transition requires --peer-save, --prepared-room, --prepared-peer-entry, --prepared-act, and a complete prepared neighborhood",
            );
        }
        let single = "--prepared-neighborhood single-room";
        assert_error(
            mode,
            &[peer, room, partition, single, option],
            "--prepared-room-rect cannot be combined with --prepared-neighborhood",
        );
        assert_error(
            mode,
            &[option, "--prepared-act 2166572391 4275878552 3 61 true"],
            "--prepared-act ECLIPSE must be 0 or 1",
        );

        // Complete configurations reach the ticket check before opening archives.
        let pre_archive = "serve-character requires --game-hash N";
        for (layout, before_room, after_room) in [
            (partition, "", ""),
            (partition, "", option),
            (partition, option, ""),
            (single, "", "--prepared-act-transition 1 0 0 1"),
            (
                partition,
                "",
                "--prepared-act-transition 18446744073709551615 5 2147483647 0",
            ),
        ] {
            assert_error(
                mode,
                &[peer, before_room, room, layout, after_room],
                pre_archive,
            );
        }
        assert_error(
            mode,
            &[
                peer,
                room,
                partition,
                option,
                "--prepared-latch 88 118 287454021 4660 64 2",
                "--prepared-event-accounts AcctAlpha AcctBeta",
            ],
            pre_archive,
        );
    }

    #[test]
    fn prepared_resident_interaction_validates_cli_options() {
        let mode = "serve-character";
        let flag = "--prepared-resident-interaction";
        let option = "--prepared-resident-interaction 1";
        assert_error(
            mode,
            &[flag],
            r#"missing value for "--prepared-resident-interaction""#,
        );
        for radius in ["-1", "65536", "nearby"] {
            assert_error(
                mode,
                &[flag, radius],
                "--prepared-resident-interaction requires a valid RADIUS",
            );
        }
        assert_error(
            mode,
            &[option, option],
            "--prepared-resident-interaction may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--prepared-resident-interaction""#,
        );
        let args = [flag, "1"].into_iter().map(OsString::from);
        assert_eq!(
            super::serve_realm(args).unwrap_err().to_string(),
            r#"invalid serve-realm option "--prepared-resident-interaction""#,
        );

        let [peer, room, partition, numeric] = PAIRED_ACTOR_ARGS;
        let target = "--prepared-target 287454020 4660 4 1 3";
        for (encounter, target) in [("", ""), (numeric, target)] {
            assert_error(
                mode,
                &[peer, room, partition, encounter, target, option],
                "--prepared-resident-interaction requires --prepared-encounter resident",
            );
        }
        let resident = "--prepared-encounter resident 88 117 287454020 4660 4096";
        assert_error(
            mode,
            &[room, partition, resident, option],
            "--prepared-encounter resident requires --peer-save",
        );

        let latch = "--prepared-latch 101 117 287454021 4660 64 2";
        for interaction in [
            "",
            "--prepared-resident-interaction 0",
            "--prepared-resident-interaction 65535",
        ] {
            assert_error(
                mode,
                &[peer, room, partition, resident, latch, interaction],
                "serve-character requires --game-hash N",
            );
        }
    }

    #[test]
    fn prepared_resident_prompt_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let flag = "--prepared-resident-prompt";
        let option = "--prepared-resident-prompt 3 2";
        assert_error(
            mode,
            &[flag],
            r#"missing value for "--prepared-resident-prompt""#,
        );
        for (invalid, field) in [
            ("3", "RADIUS"),
            ("0 2", "ON_AFTER"),
            ("-1 2", "ON_AFTER"),
            ("later 2", "ON_AFTER"),
            ("18446744073709551616 2", "ON_AFTER"),
            ("3 -1", "RADIUS"),
            ("3 65536", "RADIUS"),
        ] {
            assert_error(
                mode,
                &[flag, invalid],
                &format!("--prepared-resident-prompt requires a valid {field}"),
            );
        }
        assert_error(
            mode,
            &[option, option],
            "--prepared-resident-prompt may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--prepared-resident-prompt""#,
        );
        let args = [flag, "3", "2"].into_iter().map(OsString::from);
        assert_eq!(
            super::serve_realm(args).unwrap_err().to_string(),
            r#"invalid serve-realm option "--prepared-resident-prompt""#,
        );

        let [peer, room, partition, numeric] = PAIRED_ACTOR_ARGS;
        let target = "--prepared-target 287454020 4660 4 1 3";
        for (encounter, target) in [("", ""), (numeric, target)] {
            assert_error(
                mode,
                &[peer, room, partition, encounter, target, option],
                "--prepared-resident-prompt requires --prepared-encounter resident",
            );
        }
        let resident = "--prepared-encounter resident 88 117 287454020 4660 4096";
        assert_error(
            mode,
            &[room, partition, resident, option],
            "--prepared-encounter resident requires --peer-save",
        );
        assert_error(
            mode,
            &[peer, room, resident, option],
            "--prepared-encounter requires --prepared-room, --prepared-act, and a complete prepared neighborhood",
        );
        let without_peer_entry = "--prepared-room 4 0 0 4 1 17 23 89 117 128 \
                                  --prepared-act 2166572391 4275878552 3 61 1";
        assert_error(
            mode,
            &[peer, without_peer_entry, partition, resident, option],
            "--prepared-room with --peer-save requires --prepared-peer-entry",
        );

        // Complete configurations reach the ticket check before opening archives.
        let pre_archive = "serve-character requires --game-hash N";
        for (layout, before, after) in [
            (partition, "", ""),
            (partition, option, ""),
            (partition, "", option),
            (
                "--prepared-neighborhood single-room",
                "",
                "--prepared-resident-prompt 1 0",
            ),
            (
                partition,
                "",
                "--prepared-resident-prompt 18446744073709551615 65535",
            ),
        ] {
            assert_error(
                mode,
                &[peer, room, layout, before, resident, after],
                pre_archive,
            );
        }
        assert_error(
            mode,
            &[
                peer,
                room,
                partition,
                resident,
                option,
                "--prepared-resident-state 42 8 8",
                "--prepared-resident-state-stat 12 0 3",
                "--prepared-latch 88 118 287454021 4660 64 2",
                "--prepared-event-accounts AcctAlpha AcctBeta",
            ],
            pre_archive,
        );
    }

    #[test]
    fn prepared_waypoint_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let flag = "--prepared-waypoint";
        let option = "--prepared-waypoint 97 145 287454021 4660 2";
        assert_error(mode, &[flag], r#"missing value for "--prepared-waypoint""#);
        for (invalid, field) in [
            ("97", "Y"),
            ("97 145", "UNIT_ID"),
            ("97 145 287454021", "CLASS_ID"),
            ("97 145 287454021 4660", "REACH"),
            ("2147483648 145 287454021 4660 2", "X"),
            ("97 -2147483649 287454021 4660 2", "Y"),
            ("97 145 0 4660 2", "UNIT_ID"),
            ("97 145 4294967296 4660 2", "UNIT_ID"),
            ("97 145 287454021 65536 2", "CLASS_ID"),
            ("97 145 287454021 4660 0", "REACH"),
            ("97 145 287454021 4660 -1", "REACH"),
            ("97 145 287454021 4660 4294967296", "REACH"),
        ] {
            assert_error(
                mode,
                &[flag, invalid],
                &format!("--prepared-waypoint requires a valid {field}"),
            );
        }
        assert_error(
            mode,
            &[option, option],
            "--prepared-waypoint may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[option],
            r#"invalid serve-counter option "--prepared-waypoint""#,
        );
        let args = [flag, "97", "145", "287454021", "4660", "2"]
            .into_iter()
            .map(OsString::from);
        assert_eq!(
            super::serve_realm(args).unwrap_err().to_string(),
            r#"invalid serve-realm option "--prepared-waypoint""#,
        );

        let room = "--prepared-room 4 0 0 1 1 19 29 99 145 128";
        let act = "--prepared-act 2166572391 4275878552 3 61 1";
        let single = "--prepared-neighborhood single-room";
        for conflict in ["--peer-save p.d2s", "--prepared-peer-entry 99 146"] {
            assert_error(
                mode,
                &[room, act, single, conflict, option],
                "--prepared-waypoint requires single-character admission",
            );
        }
        assert_error(
            mode,
            &[room, act, "--prepared-room-rect 0 0 1 1", option],
            "--prepared-waypoint cannot be combined with --prepared-room-rect",
        );
        for [room, act, single] in [[room, act, ""], ["", act, single], [room, "", single]] {
            assert_error(
                mode,
                &[room, act, single, option],
                "--prepared-waypoint requires --prepared-room, --prepared-act, and --prepared-neighborhood single-room",
            );
        }

        // Complete configurations reach the ticket check before opening archives.
        // The application validates wire coordinates and placement once it has the room.
        let pre_archive = "serve-character requires --game-hash N";
        let output = "--save-out copy.d2s";
        for args in [
            [room, act, single, "", ""],
            [room, act, single, option, ""],
            [room, act, single, option, output],
            [option, room, act, single, output],
            [
                room,
                act,
                single,
                "--prepared-waypoint -2147483648 2147483647 4294967295 65535 4294967295",
                "",
            ],
            [room, act, single, option, "--prepared-idle-status 3"],
        ] {
            assert_error(mode, &args, pre_archive);
        }
        assert_error(
            mode,
            &[
                room,
                act,
                single,
                option,
                "--save fresh.d2s",
                "--initialize-fresh template.d2s",
                output,
            ],
            pre_archive,
        );
        assert_error(
            mode,
            &[
                room,
                act,
                single,
                option,
                "--prepared-encounter 98 145 4 256 1500 3 0 0",
                "--prepared-target 287454020 4660 4 1 3",
                "--prepared-target-loot 1432778632 xqz 101 16 1 2 1",
                "--prepared-target-loot-lifetime 3",
                output,
            ],
            pre_archive,
        );
    }

    #[test]
    fn prepared_owner_life_from_save_rejects_invalid_cli_options() {
        let mode = "serve-character";
        let flag = "--prepared-owner-life-from-save";
        assert_error(
            mode,
            &[flag, flag],
            "--prepared-owner-life-from-save may only be specified once",
        );
        assert_error(
            "serve-counter",
            &[flag],
            r#"invalid serve-counter option "--prepared-owner-life-from-save""#,
        );
        let args = [flag, "--store"].into_iter().map(OsString::from);
        assert_eq!(
            super::serve_realm(args).unwrap_err().to_string(),
            r#"invalid serve-realm option "--prepared-owner-life-from-save""#,
        );
        assert_error(mode, &[flag, "true"], r#"missing value for "true""#);

        let room = "--prepared-room 4 0 0 1 1 19 29 99 145 128";
        let act = "--prepared-act 2166572391 4275878552 3 61 1";
        let single = "--prepared-neighborhood single-room";
        let encounter = "--prepared-encounter 98 145 4 256 1500 3 1 0";
        let output = "--save-out copy.d2s";
        for conflict in ["--peer-save p.d2s", "--prepared-peer-entry 99 146"] {
            assert_error(
                mode,
                &[room, act, single, encounter, conflict, flag],
                "--prepared-owner-life-from-save requires single-character admission",
            );
        }
        assert_error(
            mode,
            &[room, act, encounter, "--prepared-room-rect 0 0 1 1", flag],
            "--prepared-owner-life-from-save cannot be combined with --prepared-room-rect",
        );
        let resident = "--prepared-encounter resident 98 145 37 2 4096";
        let target = "--prepared-target 287454020 4660 4 1 3";
        for (encounter, target) in [("", ""), (resident, ""), (encounter, target)] {
            assert_error(
                mode,
                &[room, act, single, encounter, target, flag],
                "--prepared-owner-life-from-save requires a numeric --prepared-encounter without --prepared-target",
            );
        }
        for [room, act, single] in [[room, act, ""], ["", act, single], [room, "", single]] {
            assert_error(
                mode,
                &[room, act, single, encounter, flag],
                "--prepared-owner-life-from-save requires --prepared-room, --prepared-act, and --prepared-neighborhood single-room",
            );
        }
        assert_error(
            mode,
            &[flag, "--prepared-encounter 98 145 4 0 1500 3 1 0"],
            "--prepared-encounter requires a valid OWNER_LIFE_Q8",
        );
        assert_error(
            mode,
            &[
                flag,
                encounter,
                "--save fresh.d2s",
                "--initialize-fresh template.d2s",
                output,
            ],
            "--initialize-fresh cannot be combined with --prepared-encounter or --prepared-target",
        );
        assert_error(
            mode,
            &[flag, encounter, "--prepared-idle-status 3"],
            "--prepared-idle-status cannot be combined with --prepared-encounter or --prepared-target",
        );

        // Complete configurations reach the ticket check before opening archives.
        let pre_archive = "serve-character requires --game-hash N";
        for args in [
            [room, act, single, encounter, "", ""],
            [flag, room, act, single, encounter, ""],
            [room, act, single, encounter, flag, ""],
            [flag, room, act, single, encounter, output],
            [room, act, single, encounter, output, flag],
            [room, act, single, encounter, flag, "--huffman"],
        ] {
            assert_error(mode, &args, pre_archive);
        }
        assert_error(
            mode,
            &[
                room,
                act,
                single,
                encounter,
                flag,
                "--prepared-waypoint 97 145 287454021 4660 2",
                output,
            ],
            pre_archive,
        );
    }

    #[test]
    fn public_d2gs_games_require_explicit_exact_bindings() {
        let realm_args = |options: &[&str]| {
            [
                "--data-dir",
                "unopened fixture directory",
                "--store",
                "127.0.0.1:1",
                "--gsid",
                "7",
                "--game-id",
                "40001",
            ]
            .into_iter()
            .chain(options.iter().copied())
            .map(OsString::from)
            .collect::<Vec<_>>()
            .into_iter()
        };
        let defaults = super::parse_realm_config(realm_args(&[])).unwrap();
        assert!(defaults.public_d2gs_games.is_empty());
        assert_eq!(
            (
                defaults.game_id,
                defaults.game_count.get(),
                defaults.game_slots
            ),
            (40001, 1, 1)
        );
        assert!(defaults.live_world, "serve-realm hosts the live world by default");
        let probe = super::parse_realm_config(realm_args(&["--admission-probe"])).unwrap();
        assert!(!probe.live_world);
        let live = super::parse_realm_config(realm_args(&["--live-world", "--game-slots", "64"])).unwrap();
        assert!(live.live_world && live.game_slots == 64);
        for (options, expected) in [
            (&["--admission-probe", "--live-world"][..], "--admission-probe cannot be combined with --live-world"),
            (&["--game-slots", "65"][..], "--game-slots requires 1 through 64"),
            (&["--game-slots", "0"][..], "--game-slots requires 1 through 64"),
            (&["--admission-probe", "--game-slots", "3"][..], "--game-slots requires 1 through 2"),
        ] {
            let error = super::parse_realm_config(realm_args(options)).err().expect("rejected");
            assert_eq!(error.to_string(), expected, "{options:?}");
        }
        let with_endpoint =
            super::parse_realm_config(realm_args(&["--advertise", "127.0.0.1:4000"])).unwrap();
        assert!(with_endpoint.public_d2gs_games.is_empty());
        assert!(with_endpoint.advertised.is_some());

        let option = "--public-d2gs-game";
        let config = super::parse_realm_config(realm_args(&[
            option,
            "40003",
            "Public C",
            option,
            "40001",
            "  PubLIC A ",
            option,
            "40002",
            "  PubLIC A ",
            "--game-count",
            "3",
            "--game-slots",
            "2",
        ]))
        .unwrap();
        assert_eq!(
            config.public_d2gs_games,
            std::collections::BTreeMap::from([
                (40001, "  PubLIC A ".to_owned()),
                (40002, "  PubLIC A ".to_owned()),
                (40003, "Public C".to_owned()),
            ])
        );

        // These calls fail before loading archives or binding a listener.
        let reject = |options: &[&str], expected: &str| {
            assert_eq!(
                super::serve_realm(realm_args(options))
                    .unwrap_err()
                    .to_string(),
                expected,
                "{options:?}",
            );
        };
        reject(&[option], r#"missing value for "--public-d2gs-game""#);
        reject(&[option, "40001"], "--public-d2gs-game requires NAME");
        for invalid in ["-1", "65536", "unknown"] {
            reject(
                &[option, invalid, "Public"],
                "--public-d2gs-game requires a valid ID",
            );
        }
        for name in ["Public", "Another"] {
            reject(
                &[option, "40001", "Public", option, "40001", name],
                "--public-d2gs-game repeats ID 40001",
            );
        }
        for invalid in ["0", "65535", "40000", "40002"] {
            reject(
                &[option, invalid, "Public"],
                "public D2GS game ID must be in the configured game range",
            );
        }
        reject(
            &[option, "40003", "Public", "--game-count", "2"],
            "public D2GS game ID must be in the configured game range",
        );
        reject(
            &[
                option,
                "65534",
                "Public",
                "--game-id",
                "65534",
                "--game-count",
                "2",
            ],
            "realm game ID range must stay in 1..=65534",
        );
        for invalid in [
            "",
            "abcdefghijklmnop",
            "x\ty",
            "x\0y",
            "x\u{7f}y",
            "R\u{e9}alm",
        ] {
            reject(
                &[option, "40001", invalid],
                "public D2GS game name must contain 1 to 15 printable ASCII bytes",
            );
        }

        for mode in ["serve-character", "serve-counter"] {
            assert_error(
                mode,
                &["--public-d2gs-game 40001 Public"],
                &format!("invalid {mode} option \"--public-d2gs-game\""),
            );
        }
    }
}
