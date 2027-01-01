# d2-server

[![License](https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg)](https://github.com/5andr0/d2-server/blob/main/LICENSE)
[![Discord](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fdiscord.com%2Fapi%2Fv10%2Finvites%2FSaaFAgVAN5%3Fwith_counts%3Dtrue&query=%24.approximate_presence_count&suffix=%20online&label=&logo=discord&logoColor=ffffff&color=7389D8&labelColor=6A7EC2)](https://discord.gg/SaaFAgVAN5)
![Status](https://img.shields.io/badge/status-work%20in%20progress-yellow)
![Development](https://img.shields.io/badge/development-alpha-orange)

A headless Diablo II 1.14d game server in Rust. It accepts 1.14d clients over TCP/IP or through a realm.
Use a licensed classic installation or compatible Diablo II: Resurrected (D2R) data. Both use the 1.14d protocol by default.
For an experimental TCP/IP game with native tables and edition 3 v105 characters, see
[Native D2R hosting](ADDITIONS.md#native-d2r-hosting). This requires a client that implements the project's protocol extensions.

For a private realm, follow the [standalone `d2-gateway` and `serve-realm` setup](ADDITIONS.md#legacy-realm).
See [Hosting and data options](ADDITIONS.md) for the control channel, prepared games and [game commands from a mod](ADDITIONS.md#game-commands-from-a-mod).

| Path | Content |
| --- | --- |
| `crates/d2-server-data/` | archives, data sources and tables, DS1/DT1 records, seeds, unit GUIDs and timers |
| `crates/d2-server-drlg/` | presets and map generation, room population, tile collision and paths |
| `crates/d2-server-game/` | units, world, quests, items, egress, sessions, the host, transports and the counter |
| `src/`, `tests/` | the `d2-server` crate: the realm, the `d2-server` executable and the TCP end-to-end tests |
| `scripts/` | native end-to-end checks and the Linux Docker runner |

## Windows x64 quick start

Download `d2-server-windows-x64.zip` and its `.sha256` file from the [releases page](https://github.com/5andr0/d2-server/releases).
[Verify and extract the ZIP](.github/RELEASING.md), then run one of these commands in PowerShell from the extracted folder.

```powershell
# Find the Battle.net installation automatically
.\d2-server.exe serve-tcpip -ip 127.0.0.1

# Use a D2R installation or a full extraction for a 1.14d game
.\d2-server.exe serve-tcpip -ip 127.0.0.1 --data-dir "D:\Games\Diablo II Resurrected"
.\d2-server.exe serve-tcpip -ip 127.0.0.1 --data-dir "D:\D2R-extracted"

# Override tables such as levels.txt using the detected installation
.\d2-server.exe serve-tcpip -ip 127.0.0.1 --config-dir "D:\Tables"
```

You can combine `--data-dir` and `--config-dir`. Raw tables still need base files for maps, strings and animations.
To check the selected data without starting a game, run `.\d2-server.exe check-data data/global/excel/levels.txt` with the same options.
Windows checks Battle.net's registry entry first, then the Program Files folders, including
`C:\Program Files (x86)\Diablo II Resurrected`. An explicit path always wins. On other platforms supply `--data-dir`.
The ZIP excludes game data, saves and captures. For tests, point `D2_SERVER_TEST_DATA` at the licensed classic installation.

## Credits

Special thanks to [jaenster](https://github.com/jaenster) for [Redivivus](https://github.com/jaenster/redivivus), the foundation of this Rust port, and [d2-dedicated-server](https://github.com/jaenster/d2-dedicated-server) for its realm integration work.

Special thanks to [Nugwa628](https://github.com/Nugwa628) and the [d2rAI-toolkit](https://github.com/Nugwa628/d2rAI-toolkit) contributors for documenting monster AI and the Pandemonium Event.

Thanks to The Phrozen Keep community for [D2MOO](https://github.com/ThePhrozenKeep/D2MOO) and its work documenting Diablo II internals.

## Licence

Copyright (C) 2026 the d2-server contributors

This program is free software: you can redistribute it and/or modify it under the terms of the GNU Affero
General Public License as published by the Free Software Foundation, either version 3 of the License, or (at
your option) any later version ([LICENSE](LICENSE)). This program is distributed in the hope that it will be
useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A
PARTICULAR PURPOSE. See the GNU Affero General Public License for more details.

See [third-party notices](NOTICE.md) for attribution and license terms.

## Server compatibility tools

This crate provides a headless D2GS host and an original persistent counter application. It uses the protocol crates `d2-gs`, `d2-items`, `d2-save`, `d2-tables`, `d2-bits` and `d2-realm` (tests also `d2-bnet` and `d2-mpq`) from the repository `d2-proto`, pinned by revision in `Cargo.toml`. `d2-gs` and `d2-bnet` are built with their `server` direction feature only (server-to-client encoders, client-to-server decoders); the tests add the `client` feature through the dev-dependencies, because they also play the client. Inside the `d2/` layout the committed `.cargo/config.toml` points the pin at the sibling checkout `../d2-proto`, which must then exist. The build needs Rust 1.93 or newer, plus the platform's ordinary linker.

## Read the installed archives

Run these commands from the repository root. On this Windows host the legacy installation is `C:\Program Files (x86)\Diablo II`. On Linux use the directory holding the same archives.

```sh
cargo build --release --locked
cargo run --release --locked -- check-data --data-dir /path/to/Diablo-II \
  data/global/excel/levels.bin data/local/lng/eng/expansionstring.tbl
```

The command prints the member, winning archive and byte count. Lookup order is `Patch_D2.mpq`, `d2exp.mpq`, then `d2data.mpq`. Filenames are matched case-insensitively. Expansion is the default. `--classic` allows a missing expansion archive. The tool opens archives read-only.

### Choose the data layout and override tables

These options select data for 1.14d games and tools. For native games use `--d2r` on
`serve-tcpip`, `serve-control` or [`serve-realm`](ADDITIONS.md#native-34-private-realm).

| Option | Meaning |
| --- | --- |
| `--data-dir PATH` | Classic MPQ directory, D2R installation with `.build.info`, or full extraction containing `data/global/dataversionbuild.txt` and the original directory tree. |
| `--data legacy\|d2r` | Force the layout. With no override, D2R markers select D2R and other explicit paths select classic MPQs. |
| `--config-dir PATH` or `--mod-dir PATH` | Override tables from a flat folder of `.txt` files or an extracted tree under `data/global/excel/`. Missing tables come from the base data. |
| `--d2r-unverified-build` | Allow conversion of an unchecked build with a warning where supported. Unavailable on `serve-tcpip` or with `--d2r`. |

```sh
cargo run --release --locked -- check-data --data-dir /path/to/Diablo-II --mod-dir /path/to/mod \
  data/global/excel/levels.txt
cargo run --release --locked -- check-data --data d2r --data-dir /path/to/extracted-build --d2r-report
```

`check-data` prints the origin of each member: the archive name, the path under its directory (`mod:` plus the path for the override directory), `storage:` plus the path in an installation's storage, `compiled from the text tables`, `compatibility rules` for a table the later build does not ship, or `string files`. Loose-layout lookups ignore case per path component, refuse a name that matches two entries differing only in case, and never follow symbolic links or leave the directory.

Without `--d2r`, game rules, messages and save formats stay 1.14d even when the server detects a D2R installation.
`--data d2r` needs no classic install. The shared `d2-compat` crate converts the later build's text tables,
animation data and string files for 1.14d. The server compiles the converted text tables and ignores the
later build's own `.bin` files. The conversion

- drops the content the later build adds and keeps only the 1.14d rows, in the 1.14d order of the tables indexed by position;
- keeps the 1.14d stat ids, function ids, field widths and references between tables, and refuses a table whose values need a wider field, naming the row and column;
- gives those rows their 1.14d values, both the ones the game plays by and the ones a client only shows;
- builds the tables the later build does not ship and gives renamed and removed columns their 1.14d form.

The later build's graphics references (object tokens, level entry files) and two hireling name keys its string files lack stay as the later build has them. The rules name the builds they were checked against; another build (`data/global/dataversionbuild.txt`) is refused unless `--d2r-unverified-build` is given. A table that lacks a row or column the rules name is refused, naming it. `check-data --data d2r --d2r-report` lists every table and every change.

A local character written under `--data d2r` in compatibility mode gets a `<save>.layout` file beside its save.
The loader requires a matching layout and treats unmarked saves as `legacy`. Writing `d2r` into the marker
selects the converted layout. It cannot convert a character to v105. `serve-realm` requires legacy data
because the realm store records no layout.

## Inspect a legacy character save

```sh
cargo run --release --locked -- check-save /path/to/character.d2s
```

The command verifies the version-96 signature, declared length, and checksum, then prints the name, class ID, level, and status byte. It opens the file read-only. The item, quest, and other sections remain opaque to this check. A valid envelope alone does not establish that the game server can load the character.

## Exercise the transport

```sh
cargo run --release --locked -- serve-probe --listen 127.0.0.1:4000
```

The probe accepts one loopback connection, sends the D2GS compression greeting, and responds to typed ping packets until the peer closes. Add `--huffman` to exercise the shared server encoder with compression.

## Run the counter application

```sh
cargo run --release --locked -- serve-counter \
  --data-dir /path/to/Diablo-II --save ./counter.save --profile TestCounter \
  --game-hash 52521 --game-token 61 --listen 127.0.0.1:4000
```

On Windows, use `--data-dir 'C:\Program Files (x86)\Diablo II'` and put the command on one line in PowerShell. Use a writable directory for the save. The loopback listener can greet several pending peers while a single admitted session owns the application. The supplied profile and decimal ticket values are for local test sessions. Add `--huffman` for compressed replies. The optional `--sessions N` caps accepted attempts, including rejections. The host lets those attempts finish before it exits.

The host loads `levels.bin` from the installed MPQ overlay before it listens. After validating the local ticket, it sends GameFlags (`0x01`), GameLoading (`0x00`) and LoadSuccessful (`0x02`). It waits up to five seconds for JoinAct (`0x6B`) before loading application state and sending its first application packets. A connection that closes before JoinAct leaves application state untouched.

Pings sent before logon receive no reply. After ticket validation the host replies with a 33-byte pong while it waits for JoinAct and during a loaded session. Heartbeats leave the admission deadline intact.

Both application hosts accept an optional `--game-name NAME` of 1 to 15 non-NUL bytes. This label is separate from the character profile. The D2GS hosted-game list request (`0x6A`) returns the configured game and counts the occupied application slots, followed by a terminator. Omit the option for a terminator-only reply. List requests leave admission and idle deadlines intact.

The counter application receives `increment` or `status` as typed D2GS chat packets and returns `count=N frame=F`. The test client in `tests/counter_host.rs` drives this exchange using the shared codec. It starts its own server processes on ephemeral ports.

The server applies commands in arrival order at a 40 ms frame boundary. A normal leave (`0x69`) processes commands queued before it, sends `0xB0`, drains the pending replies, and sends `UnloadComplete` and `GameExitSuccessful` in one group. The host saves before it closes the connection. A dropped socket saves the state from frames already applied. A single writer lock covers each configured save path. The host syncs a temporary file before atomically replacing the save. On rejoin the application reloads the saved count. The single-profile host starts a new frame sequence for that session.

Other headless applications can implement `session::Application` to own state and handle typed commands. The frame gate preserves the 31-bit clock mask and limited catch-up, including stalls across a masked-clock rollover. The current application uses a local ticket and its own counter save format.

### Run two counter profiles

```sh
cargo run --release --locked -- serve-counter \
  --data-dir /path/to/Diablo-II --save ./alpha.save --profile TestCounter \
  --peer-save ./beta.save --peer-profile TestPeer \
  --game-hash 52521 --game-token 61 --game-name PairedCounter --listen 127.0.0.1:4000
```

Supply both peer options together. The profiles must have distinct names, and their save and lock paths must resolve to separate files. Each profile has its own counter and save. Both tickets share the game hash, token and optional catalogue name. The named catalogue reports the number of occupied slots across both profiles. `--sessions` still counts accepted socket attempts, including rejections.

The two profiles share frame numbers and receive replies on the connections that sent the commands. Each profile can leave and rejoin while the other continues. Periodic checkpoints write changed counters separately. A checkpoint error triggers host-wide shutdown and propagates to the caller. A save already written for one profile remains committed if the other profile's write fails.

## Stop the host orderly

Add `--exit-after SECONDS` to `serve-counter` or `serve-character` to request a host-wide stop. The positive whole-second timer starts when the listener announces its address. For a fully loaded session, the host sends `0xB0` in the negotiated framing, saves once, and sends `0x06` in the negotiated framing. Once the application session and pending socket writers finish, it sends a raw `B0` to the surviving attached socket and the remaining live transport peers. It bounds each final network write and then closes the connection. The five-second pre-logon deadline remains in effect during normal admission.

A connection accepted before stop can finish its greeting within its deadline. A ticketed peer still waiting for application load also receives the raw broadcast. The host waits for callbacks already in progress, including a synchronous save. A load that completes after stop skips its remaining bootstrap and follows the loaded-session save sequence. A graceful leave already under way completes its own sequence. A failed final save closes the attached connection after the termination notice, allows the remaining eligible peers to receive the broadcast, and propagates the save error. A failed write closes that peer's stream without retrying the shutdown sequence.

## Verify

```sh
cargo test --locked --lib
D2_SERVER_TEST_DATA=/path/to/Diablo-II \
  cargo test --release --locked --all-targets -- --include-ignored --test-threads=1
```

Realm cases start their own in-process loopback RESP2 test store, so no external store process is needed. On Windows PowerShell, set `$env:D2_SERVER_TEST_DATA = 'C:\Program Files (x86)\Diablo II'`, then run `cargo test --release --locked --all-targets -- --include-ignored --test-threads=1`. Use a release build and one test thread: many cases start server processes and compare frame timing. The opt-in tests compare archive bytes with the `d2-mpq` reader and exercise rejection, raw and Huffman sessions, packet dispatch, abrupt disconnect, orderly leave, and restoration after a server restart.

Cases that need the installed data skip when `D2_SERVER_TEST_DATA` is unset. Two more variables are optional: `D2_SERVER_TEST_DATA_D2R` names a directory holding a later build's files in their loose layout (its case also needs `D2_SERVER_TEST_DATA` and compares every compiled table with the classic archives' one), and `D2_SERVER_TEST_DATA_D2R_INSTALL` names one or more installations as a path list (its case reads each one's storage and, when `D2_SERVER_TEST_DATA_D2R` is set too, compares it with the loose files); their cases skip when unset.

### Run the suite natively on Linux

On a Linux host, install the toolchain from `rust-toolchain.toml` (rustup picks it up) and a C toolchain for the linker. Then run the same commands as on Windows:

```sh
cargo build --release --locked
D2_SERVER_TEST_DATA=/path/to/Diablo-II \
  cargo test --release --locked --all-targets -- --include-ignored --test-threads=1
```

The host finds `Patch_D2.mpq`, `d2exp.mpq` and `d2data.mpq` by a case-insensitive scan of the data directory and looks members up through the case-insensitive MPQ name hash, so the data directory may live on a case-sensitive filesystem. Two archive names that differ only in case are refused as ambiguous.

From Windows, `scripts/linux-docker.sh` runs the suite natively on Linux in Docker Desktop with the official Rust image pinned to `rust-toolchain.toml`. Run it in Git Bash from anywhere in the checkout:

```sh
LANE=d2-linux scripts/linux-docker.sh suite     # full suite, release, ignored cases included
LANE=d2-linux scripts/linux-docker.sh e2e       # native end-to-end check below
LANE=d2-linux scripts/linux-docker.sh build     # compile every target without running it
LANE=d2-linux scripts/linux-docker.sh clean     # remove the containers and volumes
```

Repeat runs are incremental. Each run copies the build inputs from the checkout, with their modification times, into the test container's own filesystem as a gzip tar through `docker cp`: the checkout and its sibling `../d2-proto` (the `.cargo/config.toml` patch of the d2-proto pin), `rust-toolchain.toml` and `.cargo/config.toml`. The cargo target directory stays in the named volume `$LANE-target`. A run without source changes compiles nothing, and an edited file rebuilds only the units that depend on it. The copy disappears with the container, so deleted and renamed files cannot linger. The checkout is never written. Measured on 2026-12-08 on a loaded 16-core host, `build` mode: with the earlier bind-mounted checkout and target directory, a cold build took 1,059 s, an unchanged rerun 256 s and a one-line edit of a binary-only module 962 s. With the copy, an unchanged rerun takes 7-32 s (cargo itself under 1.3 s) and the same edit rebuilds only the `d2-server` package in 328 s. Streaming the same tar through `docker run -i` instead of `docker cp` took about 25 times longer on Docker Desktop.

The script copies `Patch_D2.mpq`, `d2exp.mpq` and `d2data.mpq` from the installed data (`D2_DATA`, default `C:/Program Files (x86)/Diablo II`) once into the named volume `$LANE-data`, because reading the archives through Docker Desktop's file sharing made server startup exceed the tests' 30-second readiness budget under load. The test container refreshes a staged archive whose size differs before it starts cargo. `D2_DATA_STAGE=0` mounts `D2_DATA` read-only directly. The crate download and git caches go to the named volumes `$LANE-cargo` and `$LANE-cargo-git`, because a bind-mounted registry stalled Docker Desktop's file sharing while cargo wrote crate files. The built Linux executable is `build/x86_64-unknown-linux-gnu/release/d2-server` in the `$LANE-target` volume. Realm cases run against their own in-process loopback store inside the test container. Use `--test-threads=1` (the script's default): many cases start server processes and compare frame timing. Choose a distinct `LANE` for each concurrent run.

### Platform qualification

Last full qualification: 2026-12-08 at `b0285ee0a`, Rust 1.99.1, release build, `--include-ignored --test-threads=1`.

| Platform | Full suite, 27 targets | Native end-to-end check, 10 cases |
| --- | --- | --- |
| Windows 11, `x86_64-pc-windows-msvc` | 1,623 passed, 0 failed | 10 passed |
| Linux, Debian bookworm in Docker, `x86_64-unknown-linux-gnu` | 1,623 passed, 1 failed on the first pass, 3 of 3 reruns of the failed case passed | 10 passed |
| Windows 11, `x86_64-pc-windows-gnu` without MSVC or the Windows SDK (2026-12-08, same code at `b9fd9c320`) | 1,623 passed, 0 failed | 10 passed |

The Linux failure was a 5-second client read timeout. It happened during a 5.2-second server stall while the live world was being created at the first join. The two totals differ because of platform-gated tests: Linux runs two `cfg(unix)` symlink-rejection tests and Windows runs one `cfg(windows)` process-priority test. The Linux executable needs only `libc.so.6` (glibc 2.34 or newer), `libgcc_s.so.1` and the dynamic loader, and `cargo tree --target x86_64-unknown-linux-gnu` lists no `windows*` or `winapi*` crate. The MSVC executable imports only system DLLs: kernel32, ntdll, ws2_32, bcryptprimitives and an api-ms-win-core synchronization set. Building it requires the MSVC linker and the Windows SDK import libraries. No build uses Wine, StormLib or a C library: the pure-Rust `stormlib-rs`, `pklib` and `libbz2-rs-sys` crates read the archives. macOS is not qualified at runtime: `cargo check --release --locked --all-targets` passes for `aarch64-apple-darwin` and `x86_64-apple-darwin` with the same warnings as Linux, and the macOS dependency graph has no `windows*`, `winapi*` or C-building crate. `.github/workflows/d2-server.yml` is a manually triggered matrix (Linux, Windows MSVC and GNU, macOS on Apple silicon and Intel) for the data-free tests.

### Build without the Windows SDK

The `x86_64-pc-windows-gnu` build needs neither MSVC nor the Windows SDK. Use the GNU host toolchain, so build scripts and procedural macros also link with MinGW. Its bundled `self-contained` gcc and ld link the executable. Raw-dylib imports (`windows-sys`, `getrandom`) also need a working `dlltool`. The bundled `dlltool.exe` cannot run because the bundle has no `as.exe`, so pass a MinGW-w64 binutils `dlltool` (for example from a MinGW-builds release archive) with `-Cdlltool`:

```sh
rustup toolchain install 1.99.1-x86_64-pc-windows-gnu --profile minimal
export RUSTUP_TOOLCHAIN=1.99.1-x86_64-pc-windows-gnu CARGO_TARGET_DIR=target/gnu
export CARGO_ENCODED_RUSTFLAGS=-Cdlltool=C:/path/to/mingw64/bin/dlltool.exe
cargo build --release --locked --target x86_64-pc-windows-gnu
```

The executable imports only system DLLs: kernel32, ntdll, userenv, ws2_32, msvcrt, bcryptprimitives and api-ms-win-core-synch-l1-2-0, with no delay imports. Run the suite with the same environment and the usual test command plus `--target x86_64-pc-windows-gnu`. Run the end-to-end check with `.\scripts\native-e2e.ps1 -Toolchain 1.99.1-x86_64-pc-windows-gnu -Target x86_64-pc-windows-gnu`. Keep `CARGO_TARGET_DIR` separate from the MSVC build. The two host toolchains otherwise rebuild each other's build scripts.

### Native end-to-end check

`scripts/native-e2e.sh` (Linux, or `scripts/linux-docker.sh e2e` from Windows) and `scripts/native-e2e.ps1` (Windows PowerShell) run one cargo test launch over the cases that start the real `d2-server` executable and drive it with a scripted 1.14d client over TCP:

| Stage | Executable mode | Cases |
| --- | --- | --- |
| Realm store: registration, CREATE, vouch, logon, JoinAct, save, close, reload of a store-written save, two seats | `serve-realm --admission-probe` | `realm_executable_admits_one_vouched_saved_character`, `realm_executable_reloads_raw_hotkey_save_in_huffman`, `realm_two_seats_write_fenced_terminal_hotkeys` |
| Chained live realm session: two clients join the Rogue Encampment, run into the Blood Moor, fight and kill, pick up, drink, cast Town Portal, die and resurrect, save, restart and readmit | `serve-realm` (live world) | `realm_live_world::realm_live_world_plays_two_characters_through_the_blood_moor_across_a_restart` |
| Local live world walk: two saved characters walk into the Blood Moor, rewrite saves in place, restart and readmit | `serve-character --live-world` | `realm_live_world::character_live_world_walks_two_saves_into_the_blood_moor_and_readmits_the_rewritten_save` |
| Fight and kill, persisted reward, restart and rejoin | `serve-character` prepared target | `scalar_character_executable_strikes_authored_target_and_readmits`, `scalar_character_executable_persists_authored_target_reward_after_defeat` |
| Item drop and pickup, save, restart and rejoin | `serve-character` prepared loot | `scalar_character_executable_persists_picked_up_authored_loot` |
| Every save trigger, process restarts, fresh characters of all classes | `serve-character --persist` | `persisted_character_survives_every_save_trigger_and_process_restarts`, `fresh_characters_of_every_class_are_created_saved_and_reloaded` |

```sh
D2_SERVER_TEST_DATA=/path/to/Diablo-II scripts/native-e2e.sh
```

```powershell
$env:D2_SERVER_TEST_DATA = 'C:\Program Files (x86)\Diablo II'
.\scripts\native-e2e.ps1
```

The `counter_host` integration suite also exercises the full set of live-world scenarios (Acts I–V, Secret Cow Level, Maze dungeons, Horadric Cube, socketing/runewords, trade, PvP, NPC stores/gamble/repair/respec, shrines/barrels, and open-host save transfer).

Run `cargo test --locked --test hosted_catalogue` for the scripted local game-list check. It covers raw and Huffman framing, admission and occupancy transitions, and the terminator-only default without installed archives.

Run `cargo test --locked --test host_shutdown` for the two-peer shutdown check. It compares exact terminal bytes and EOF in both framing modes and holds the save callback to verify when the shutdown packets appear.

The Huffman listener answers an unvouched join with `AF 01` and closes the connection immediately.

For a local bootstrap check, run the counter command with `--huffman --sessions 1` on an unused loopback port. From an installed d2r-client package with its normal asset settings, run the following in PowerShell, replacing the port if needed.

```powershell
$env:D2R_PACKET_HEADERS = '1'
$env:D2R_D2GS_CAPTURE = Join-Path $PWD 'counter-bootstrap-wire.txt'
'quit' | & .\d2r-client.exe attach 127.0.0.1:4000 52521 61 0 TestCounter
```

The server sends LoadSuccessful before receiving `0x6B` and assigns the player afterward. Use the raw wire capture to check this boundary. The client's packet log records when it consumes a buffered packet and can show LoadSuccessful after the JoinAct write.

## Verify save-backed character admission

```sh
cargo run --release --locked -- serve-character \
  --data-dir /path/to/Diablo-II --save /path/to/character.d2s \
  --game-hash 52521 --game-token 61 --listen 127.0.0.1:4000 --sessions 1
```

Use an initialized version-96 Classic or Expansion save and send its name and class in the logon request. The server reads and validates the configured save at startup. Its status selects Classic or Expansion and Softcore or Hardcore. Local `serve-character` always uses Normal difficulty and advertises a non-Ladder game. Classic accepts classes 0 through 4. Both modes use the full configured set of legacy archives and installed tables, including `itemstatcost.txt` and `levels.bin` for starting-town metadata. On JoinAct it validates the saved sections used by admission, including inventory and corpse records, and decodes the character stats and skill ranks before sending CreatePlayer (`0x59`). Expansion saves also use the expansion-tail reader for hireling and golem records. Invalid stat or skill sections receive SystemError (`0xB4`) with code 4 or 5, and the listener remains available to other connections. The automated clients in `tests/counter_host.rs` check assignment and refusal bytes in raw and Huffman modes. Authoritative player state and world initialization remain open.

To check Classic admission, terminal snapshot and fresh admission with the installed tables, run the targeted fixture.

```sh
D2_SERVER_TEST_DATA=/path/to/Diablo-II \
  cargo test --release --locked --test counter_host classic_character_preserves_and_readmits_a_terminal_snapshot -- --ignored
```

### Write a local terminal snapshot

Add `--save-out /path/to/new-snapshot.d2s` to the single-character command. The output must be a new path in an existing directory. The host reserves a sibling `.lock` and publishes one snapshot at the first terminal save step for an admitted session. It updates the save timestamp, recomputes the checksum, and leaves the input file untouched. Start another `serve-character` with the emitted snapshot as `--save` to check restart admission. To write again after restarting, choose a new output path.

The snapshot also applies accepted intrinsic base-skill bindings and clears sent by that admitted connection with `0x51`. Slots without an accepted change retain their original values, including unrelated item-indexed bindings. The command has no immediate reply. The character bootstrap keeps the same four packets.

### Persist a local character in place

Add `--persist` instead of `--save-out` to rewrite the `--save` file itself on every save, even when the character has not changed. The host holds a sibling `.lock` for its lifetime and replaces the file atomically at each periodic save (every 8,192 frames while a character is loaded) and at each leave, disconnect, `0x70` disconnect request, idle timeout and host stop. Each write updates the save timestamp and checksum. A later admission on the same host and a restarted host both load the written file. With `--initialize-fresh`, the first save replaces the header-only fresh file with the initialized character.

Without `--save-out` or `--persist`, admission is read-only. The realm callback suppresses metadata-only saves. Item-specific hotkey commands and world state persistence remain open.

### Admit two saved characters

```sh
cargo run --release --locked -- serve-character \
  --data-dir /path/to/Diablo-II --save /path/to/alpha.d2s --peer-save /path/to/beta.d2s \
  --game-hash 52521 --game-token 61 --game-name PairedSaves --listen 127.0.0.1:4000
```

Use two distinct initialized version-96 saves in the same Classic or Expansion mode for the local Normal, non-Ladder game. Both characters must be Softcore or both Hardcore, and their names must differ ignoring ASCII case. The loopback host reads each name and class from its save. Each client sends the corresponding name and class with the shared game hash and token. The optional game name advertises one game with up to two occupied slots. `--sessions` counts accepted socket attempts, including rejected logons.

This read-only probe validates each save and delivers its admission and bootstrap packets over the connection that requested them. Each character can leave and rejoin independently.

## Host live realm games

`serve-realm` hosts live realm games by default, and `--live-world` names this mode explicitly. A trusted gateway such as [d2-gateway](https://github.com/5andr0/d2-gateway) sends CREATE and JOIN through its loopback RESP2 store endpoint (`127.0.0.1:6380` by default). Each game runs the generated world on the server: walking, combat, items, quests, death and resurrection. With `--write-saves` the saves carry the live items and experience. `--game-seed SEED` fixes the seed of every game's world.

`--game-slots N` hosts up to 64 games at once behind the one game listener and GSID, within the `--game-count` lifetime budget. Each game has its own world, seed, unit and item counters, timers and 25 Hz frame clock. The games share only the installed data tables.

A CREATE gets `SERVER_FULL` when every slot is taken, when the lifetime budget is used up, or when a hosted game already has that name (compared without case). A JOIN of a full or unknown game is refused.

A game closes as soon as its last player leaves, or once nobody has joined it for 1,500 frames. Its slot then takes the next CREATE. The heartbeat reports the live games, and it is full while every slot is taken or no game ID is left. Once the budget is used up and the last game closes, the host exits.

```sh
D2_SERVER_TEST_DATA=/path/to/Diablo-II \
  cargo test --release --locked --test counter_host multigame:: -- --ignored --test-threads=1
```

The first of these two tests runs three games at once with joins, leaves, a refused join and refused creates. It checks that no client reads another game's characters, and that each game numbers its players and items from its own counters. It closes one game while the others keep stepping, reuses that slot, and closes a game nobody joined on its vacancy frame. The second test hosts a live game with a single seat.

## Host a TCP/IP game

`serve-tcpip` hosts one game for the game's own TCP/IP mode, without a gateway or realm store: clients host or join it by
the host's address. All players share one live world, as in a realm game.

```sh
d2-server serve-tcpip -ip 0.0.0.0 --data-dir /path/to/Diablo-II
d2-server serve-tcpip -ip 192.168.1.10:4000 --data-dir /path/to/Diablo-II --game-name Cows --difficulty hell
```

To host a named native game on loopback with a supported D2R installation, run

```powershell
.\d2-server.exe serve-tcpip -ip 127.0.0.1:4001 --d2r --data-dir "D:\Games\Diablo II Resurrected" --game-name Native --terror-zones on
```

On build 95032 add `--shared-stash` to enable [paired character and account saves](ADDITIONS.md#shared-stash-on-build-95032) for every participant.
See [Native D2R hosting](ADDITIONS.md#native-d2r-hosting) for the required profile, save restrictions
and failure handling. Compatibility with the retail D2R client is unverified.

| Option | Meaning |
| --- | --- |
| `-ip ADDR[:PORT]` | the address to listen on; the port defaults to 4000 |
| `--data-dir PATH`, `--data legacy\|d2r`, `--mod-dir PATH` | game data and compatibility overrides (see above) |
| `--shared-stash` | require paired saves with `--d2r` and a matching build 95032 client |
| `--d2r` | require native negotiation and expansion games on build 93847 or 95032. Excludes `--classic`, legacy data and table overrides |
| `--seats N` | the most players in the game, 1 to 8 (the default) |
| `--game-seed SEED` | fixes the seed of the game's world instead of the clock |
| `--game-name NAME` | create the game at startup under this name (1 to 15 printable bytes), for clients that join |
| `--difficulty normal\|nightmare\|hell` | with `--game-name`: its difficulty, normal by default |
| `--hardcore` | with `--game-name`: a hardcore game |
| `--classic` | with `--game-name`: a classic game instead of an expansion game |
| `--terror-zones on\|off` | with `--d2r --game-name`, request zones (default on). The creator must already have defeated Baal on this difficulty |
| `--exit-on-input-end` | end the game when standard input reaches its end, as Ctrl-C does |

Without `--game-name` the first client that hosts creates the game with its own settings, and the game ends when
that client leaves. With `--game-name` the game exists from the start, clients only join it, and it ends when its
last player leaves. A join is refused while no game exists, when the game is full, when the name is in the game
already and for another client version.

Each client sends its character when it joins and gets the save back in parts: every 8192 frames (about five and a
half minutes), after a death, after the Diablo and Baal quests end, when another player leaves, when it leaves
itself and when the game ends. The host writes no files.

### Running it from a launcher

A program that starts the host can rely on these outputs:

- Standard output: the line `listening on ADDR:PORT` (the bound address, so `-ip 127.0.0.1:0` reports the port the
  system chose) once the host accepts clients. The host listens while it still reads the data: a client that
  connects then gets its greeting at once in 1.14d mode. With `--d2r`, profile negotiation precedes the
  greeting. In either mode, entry waits until the data and the game world are ready.
  Nothing is printed on standard output before it. Other diagnostic lines may follow it; keep reading standard
  output and standard error until the process exits, so that a full pipe never blocks the host.
- Standard error: diagnostics while running, and the reason when the host fails, for example `serve-tcpip requires
  -ip ADDR[:PORT]`, `invalid serve-tcpip option "--x"` or the operating system's bind error such as `Address already
  in use (os error 98)`. On Ctrl-C, a termination signal or the closing of its console window it prints
  `stopping: saving every player's character`.
- Exit status:

  | Status | Meaning |
  | --- | --- |
  | 0 | the game ended (its creator or last player left), or the host was stopped by Ctrl-C, a termination signal, the console window closing (Windows) or the end of standard input with `--exit-on-input-end` |
  | 1 | an error: a bad option, missing or unreadable data, a failed bind or a failed host; the message is on standard error |
  | 130 | a second Ctrl-C or termination signal while the first stop is still saving: the host exits at once |

- Stopping: Ctrl-C (SIGINT), SIGTERM, SIGHUP or, with `--exit-on-input-end`, closing the host's standard input ends
  the game for everyone. A successful stop sends each loaded player 0xB0, the character save and 0x06.
  A [native save failure](ADDITIONS.md#native-tcpip-saves) closes the affected connection without 0x06.
  The host exits with status 0 on orderly shutdown. A launcher that spawns the host with piped standard input and
  `--exit-on-input-end` stops it by closing that pipe, which works the same way on every system. On Windows
  Ctrl-C and Ctrl-Break stop the host this way, and so do closing its console window, logging off and shutting
  down: the host keeps the system waiting while it stops and then exits with status 0. The system ends the
  process about five seconds after these three events whether or not the stop has finished, so a launcher that
  needs every save should stop the host through its standard input or Ctrl-C first.

```sh
D2_SERVER_TEST_DATA=/path/to/Diablo-II cargo test --release --locked --test tcpip_host -- --include-ignored --test-threads=1
```

The tests run several clients against one host on a faster clock: a create, joins and refusals, both players seeing
each other, the periodic save, the saves after a leave and a dropped connection, the end of the game and a host
stop that saves every player. One test runs the real 40 ms clock for about eleven minutes and checks that the
periodic saves arrive at frames 8192 and 16384 of the game, through another player's join and leave.

### A warm host for a launcher

For native games the launcher can set `game.terror_zones` to true or false and
`game.creator` to the selected character name. See [Native Terror Zones](ADDITIONS.md#native-terror-zones)
for the admission rules and the negotiated game creation option.

`serve-control` reads the data once and then hosts one `serve-tcpip` game after another on command, so a launcher
can start it with the program and host a game at once when the player asks for one.

```sh
d2-server serve-control [--data-dir PATH] [--data legacy|d2r] [--mod-dir PATH] [--d2r-unverified-build]
d2-server serve-control --d2r --data-dir /path/to/D2R
```

The second command selects native mode for the life of the process. Use expansion games only
(`"classic":false`). Restart without `--d2r` to serve 1.14d clients.

Standard input takes one JSON object per line; standard output carries only event lines, one JSON object each;
the log goes to standard error. Unknown fields are ignored. A command's optional `id` string comes back in the
events it causes, and every event of a hosted game carries the `id` of its `host` command (`null` without one).
Commands sent before `ready` wait for it.

| Command | Meaning |
| --- | --- |
| `{"cmd":"host","id":ID,"listen":"ADDR[:PORT]","seats":1..8,"game_seed":SEED\|null,"game":null\|{"name":NAME,"difficulty":"normal"\|"nightmare"\|"hell","hardcore":BOOL,"classic":BOOL}}` | host a game: `listen` is required (port 4000 when only an address is given), `seats` defaults to 8, `game_seed` to a seed from the clock. Without `game` the first client's create makes the game; with it the host creates the game, as `--game-name` does. One game at a time |
| `{"cmd":"stop-host","id":ID}` | end the game with the same save and exit handling as an orderly TCP/IP stop |
| `{"cmd":"status","id":ID}` | report the host's state |
| `{"cmd":"shutdown"}` | end any game in order, then exit |

| Event | Meaning |
| --- | --- |
| `{"event":"ready","protocol":1,"server":REV,"data":"legacy"\|"d2r"\|"d2r-native","data_build":N\|null,"load_ms":N}` | the data is read. `server` is the short revision of the build. Only `d2r-native` requires the native profile |
| `{"event":"prepared","difficulty":"normal"\|"nightmare"\|"hell","classic":BOOL,"ms":N}` | the next game's world is built ahead: after `ready` and after each `host-ended`, in the difficulty and mode of the last `host` command's `game` (normal expansion without one). A `host` with the same `game` mode and no `game_seed` starts from it; any other `host` builds its own world. Needs no answer |
| `{"event":"listening","id":ID,"addr":"IP:PORT"}` | the game accepts clients on this address |
| `{"event":"game","id":ID,"name":NAME,"difficulty":"normal"\|"nightmare"\|"hell","hardcore":BOOL,"classic":BOOL}` | the game exists: at the first client's create, or before `listening` for a game the host creates |
| `{"event":"player","kind":"joined","id":ID,"seat":N,"name":NAME,"class":CLASS}` | a character entered the game. Seats count from 0. The class is `amazon`, `sorceress`, `necromancer`, `paladin`, `barbarian`, `druid` or `assassin`. The control channel currently reports Warlock as `unknown` |
| `{"event":"player","kind":"left","id":ID,"seat":N,"name":NAME,"cause":CAUSE}` | it left: `left` (its own leave), `dropped` (the connection ended), `timeout`, `disconnected` (the host dropped it) or `ended` (the game ended) |
| `{"event":"save","id":ID,"name":NAME,"bytes":N,"reason":REASON}` | the host queued a save for its player. Reasons include `checkpoint`, `periodic`, `leave`, `death`, `quest` and `end` |
| `{"event":"host-ended","id":ID,"reason":REASON}` | the game ended (`stopped`, `creator-left`, `last-player-left` or `error`) and the address is free. The host is ready for the next `host`. This event does not confirm receipt of each save |
| `{"event":"status","id":ID,"state":"idle"\|"hosting","addr":"IP:PORT"\|null,"players":[{"seat":N,"name":NAME}]}` | the answer to `status` |
| `{"event":"error","id":ID,"code":CODE,"message":TEXT}` | `busy` (a game runs), `idle` (no game to stop), `bind`, `bad-command`, `data` (the data cannot be read; the process exits), `internal` |
| `{"event":"bye"}` | the last line before the process exits with status 0 |

`shutdown`, the end of standard input, Ctrl-C, a termination signal, the console window closing on Windows and an
event output that can no longer be written all end a running game as the host stop does, then the process exits.
Exit status: 0 after this orderly end, 1 when the data cannot be read (an `error` event and no `ready`), 2 for an
invalid command line, 130 for a second Ctrl-C during the stop.

```sh
D2_SERVER_TEST_DATA=/path/to/Diablo-II cargo test --release --locked --test serve_control -- --include-ignored --test-threads=1
```

## Exercise isolated realm admission

`serve-realm --admission-probe` accepts one realm-issued seat by default for one Classic or Expansion game at Normal, Nightmare, or Hell difficulty. `--seats 1` selects the same path. The Raw D2GS connection is the edge-to-backend leg. A trusted gateway or harness sends CREATE and JOIN through the loopback RESP2 store endpoint. CREATE sets the mode, difficulty, and Ladder setting. The host checks the versioned save's Classic or Expansion and Softcore or Hardcore status before issuing a seat, then matches the incoming logon and reuses the save-backed admission checks and bootstrap. All supported difficulties use the full configured set of legacy archives and installed tables. Character saves are read-only by default. With one seat per game, the host reports each game closed after its admitted session ends.

On backend JoinAct, admission checks the low five bits of the saved title byte and reads the saved act for the game's difficulty to select starting-town metadata. The saved act uses its low seven bits and falls back to Act I when the index is out of range. Normal has no title minimum. Nightmare requires title 4 for Classic or 5 for Expansion. Hell requires title 8 for Classic or 10 for Expansion. A title below the relevant minimum gets D2GS SystemError (`0xB4`) with reason `0x11` for Nightmare or `0x12` for Hell. These reasons are sent on the trusted backend's D2GS connection at JoinAct. Upstream MCP difficulty eligibility remains a separate realm check.

The linked profile follows the pinned adapter's zero database cutoff for Ladder eligibility. At backend JoinAct, the trusted CREATE Ladder setting must match bit `0x40` of the validated save status. A non-Ladder save entering a Ladder game receives `0xB4` reason `0x19`. A Ladder save entering a non-Ladder game receives reason `0x1A`. Ladder readiness sets arena bit `0x200000` and the GameFlags Ladder byte to 1. The public realm applies its own MCP eligibility checks before routing.

Point `--store` at `d2-gateway`'s loopback store endpoint (`127.0.0.1:6380` by default) or a compatible test harness that issues the realm instructions. This example uses loopback addresses. The fixed `v=1.14d-rust-admission` label distinguishes this probe from ordinary realm hosts.

```sh
cargo run --release --locked -- serve-realm --admission-probe \
  --data-dir /path/to/Diablo-II --store 127.0.0.1:6380 \
  --gsid 42 --game-id 1 --listen 127.0.0.1:4000 --exit-after 30
```

The host defaults to `127.0.0.1:4000` and advertises its bound IPv4 address and port. `--listen 127.0.0.1:0` requests an available port. `--advertise IPV4:PORT` supplies a specific advertised endpoint. Wait for the fixture registration before sending the realm instructions.

Use `--huffman` for direct realm clients that receive the backend greeting. The listener advertises `AF 01` and uses Huffman framing for server-to-client packets across all its games. Keep the default Raw mode with the current realmd game edge, which sends its own `AF 00` greeting.

`--game-count N` sets the lifetime budget for successful game creations and defaults to one. `--game-id` sets the first ID, and consecutive IDs must all fit in `1..=65534`. `--game-slots N` sets how many games can occupy the host at once and accepts 1 or 2 in the admission probe, with a default of one. An accepted CREATE occupies a slot while the game is assembling or has admitted players. All games use the same listener address and GSID.

Add `--game-count 2` to serve two successive games, or use `--game-count 3 --game-slots 2` to let the first two games overlap and create a third after a slot is released. Wait for an available heartbeat before creating a game in a released slot. Once the lifetime budget is consumed and the last game closes, the host publishes a full heartbeat and exits.

Use `--seats 2` through `--seats 8` to allow independently vouched peers in the same game at the difficulty chosen by CREATE. Each peer receives its own save-backed bootstrap on its connection. The peers in each game share a frame clock and may join at different times. While another peer remains attached, a fresh realm grant can refill a released seat. The host applies the same local seat limit to each game. The realm records the creator's player limit separately. The host reports each game closed once after its last admitted connection ends. Admission covers private bootstrap. Equipment hydration, world initialization and gameplay remain open.

The opt-in TCP test starts an in-process loopback RESP2 store and uses the installed legacy archives. It checks registration, vouch and logon matching, one admitted session, closure, and unchanged character bytes and version.

```sh
D2_SERVER_TEST_DATA=/path/to/Diablo-II \
  cargo test --release --locked --test counter_host realm_executable_admits_one_vouched_saved_character -- --ignored
```

In PowerShell, set `$env:D2_SERVER_TEST_DATA` to the install directory before running the same `cargo test` command.

Use the same environment to check two successive games, one listener, and a separate terminal save for each game.

```sh
cargo test --release --locked --test counter_host realm_executable_reuses_one_listener_for_two_games -- --ignored --exact
```

For a Normal Classic game, use the same environment and replace the test filter with `realm_classic_refuses_expansion_save_then_admits_classic_save`. This fixture checks that the Classic game declines a mismatched Expansion save and admits the matching Classic save.

For higher difficulty, use the same environment and the filter `realm_higher_difficulty_uses_saved_title_and_act`. It checks Nightmare Classic and Hell Expansion readiness, the saved act for the selected difficulty, and the backend JoinAct refusal one title step below each tested minimum.

For Ladder admission, use the same environment and the filter `realm_ladder_checks_saved_mode_at_join_act`. It checks Normal Expansion readiness and JoinAct behavior in both Ladder settings, including a matching save and each mismatch refusal after a trusted grant.

For two seats, use the same environment and replace the test filter with `realm_two_seats_re_admits_departed_character_without_closing_game`. This test checks private bootstrap delivery, seat reuse while another peer is attached, and closure after the last peer.

The `realm_eight_seats_refuse_a_ninth_peer_and_refill_a_released_seat` test fills all eight seats, checks the ninth refusal and population updates, then admits the ninth character after a seat is released and vouched again.

### Publish changed realm hotkeys

Add `--write-saves` to the isolated `serve-realm` command to publish changed intrinsic hotkey bindings and clears. The existing single-seat and shared-frame hooks check loaded sessions every 8,192 frames. The host also checks at session end. The realm stays read-only by default.

Each periodic check skips a session with a write outstanding or with hotkey rows that match the last committed image. Reverting an already committed change makes the rows eligible for another write. At session end the host captures the final rows even if a periodic write is pending. It processes the pending write before comparing the final rows. Each saved image updates the timestamp and checksum.

The host submits writes asynchronously. The realm store compares the exact bytes and version against the admitted image or the most recent successful write for that session. A match advances the version and marks the character dirty. A stale comparison leaves the current store record as found. A stale or ambiguous write result suppresses further writes for that admission. The client receives no TCP acknowledgement of database durability.

`d2-gateway` matches the exact save transaction script body and executes it atomically in Rust before acknowledging the write.
