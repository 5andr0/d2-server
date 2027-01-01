# Hosting and data options

## Hosting

`serve-tcpip` hosts a single game. Supply `--game-name` to create game 1 at startup and let clients join it.
Set `--seats` from 1 to 8. The default is eight. The game clock starts when the first client is admitted.
The game ends when its last loaded player leaves.

An ordinary leave sends the character save, termination notice and final queued messages together.
A concurrent host stop cannot cancel individual parts of that save. Once the write and save succeed,
the player can rejoin a continuing game immediately. The old connection drains late input for up to
one second without holding the seat. A host stop or a queued final write also limits the time an
earlier blocked flush can delay shutdown to one second. These are separate time limits.

With `serve-character --peer-save` and prepared target loot, `--paired-save-out` publishes a
snapshot only after the winner's pickup reply has been written and the winner leaves gracefully.
With `--egress-frames`, a retry counts only if it delivers the queued batch containing that reply.
The winner claims the same output lock as a single-character host while publishing. A competing
writer cannot publish another layout at the same path. A game with no winner leaves no lock file.

### Warm control host

Realm games share read-only tables for the same data root and game edition. Restart the host
after replacing data files. On Linux with glibc the realm asks the allocator to return unused
memory when games close. Each game keeps its own mutable state.

`serve-control` reads game data once and hosts successive games. Send one JSON object per line on stdin
and read events on stdout. The process shares compiled tables across games. Each game has its own seed,
world, unit IDs and seats.

1. `ready` means the control channel can accept commands. The host then prepares a world without starting
   the game's background threads or opening its listener.
2. `prepared` reports `difficulty`, `classic` and elapsed `ms`. A `host` request for the same mode without
   `game_seed` can use that world immediately. A different mode or an explicit seed builds its own world.
3. `listening` gives the bound address. Clients can connect and upload a character while the world loads.
   The server waits for the world before completing entry. A data error after binding ends the game and
   reports the error.
4. `stop-host` saves the players and ends the current game. Once the final save and exit packet have
   been written, the server closes the sending side and drains late input for up to one second per
   player. These waits run in parallel. After `host-ended` the process releases the old world and
   prepares another for the last game's mode. Room sets are released with their game.

`shutdown`, end of input, a closed event pipe and an orderly host stop request final saves before exit.
The first stop signal requests a graceful shutdown. A second exits with status 130. Unix logs the signal and
sender when available. Windows logs a stop message. A data load failure exits with status 1.

## Native 3.4 private realm

Run a dedicated game listener for native expansion clients. Use a separate store and game
address for 1.14d. Start the compatible standalone gateway with its own local database or
PostgreSQL and pass the gateway's loopback store endpoint to the host. The address below
is an example. The gateway must know the game listener's address and port.

```sh
d2-server serve-realm --d2r --data-dir "/path/to/Diablo II Resurrected" --store 127.0.0.1:6381 \
  --listen 127.0.0.1:4001 --gsid 1 --game-id 1 --game-count 100 \
  --game-slots 4 --seats 8 --live-world --write-saves --exit-on-input-end
```

By default the game socket requires D2RX protocol 1, layout 2, mask `0x1f` and an exact
installed build match before the greeting. Use a realm ticket and JoinAct. The server
loads and saves the character through the store. A client cannot supply a character upload.
Only initialized edition 3 v105 characters qualify. The maximum stored size is 1,048,575
bytes. Ordinary 1.14d games retain their existing envelope and message formats.

Native game creation accepts the standard game name, password and description with
Terror Zones off. To supply an explicit choice, append three more strings in order.
They hold the creating character, the owning account and the ASCII digit `1` or `0`.
An enabled game waits for that account and character and checks Baal completion on
the selected difficulty. A guest cannot turn the feature on by arriving first. JOIN
retains its existing ticket fields.

### Character service commands

Use one process per request. Supply `--d2r --data-dir PATH` on both commands. Send the
input through a binary pipe, close stdin and check the exit code before using stdout.
A rejected request returns a nonzero exit code. Diagnostics go to stderr.

- `create-realm-character` accepts one JSON object of at most 4,096 bytes. The four named
  fields are mandatory. Class IDs run from 0 through 7. A successful response is an
  initialized binary save with class equipment and skills from the installed tables.
- `inspect-realm-character` accepts one raw save and returns one line of JSON with
  `version`, `edition`, `name`, `class`, `level`, `flags`, `progression`, `max_difficulty`,
  `act`, `appearance` and `colors`. The two appearance arrays contain eleven bytes each.
  The act is zero-based, or null without one unambiguous active town. Flags carry
  hardcore, death, expansion and ladder. The gateway combines progression with the
  flags for the character list and separately authenticates the account.

A valid creation request looks like this.

```json
{"name":"MyHero","class":7,"hardcore":false,"ladder":false}
```

## Legacy realm

Run the standalone [d2-gateway](https://github.com/5andr0/d2-gateway) alongside one or more
`d2-server serve-realm` game hosts. The gateway owns the account sign-in (BNCS) and lobby (MCP)
listeners plus the durable store (an embedded `redb` file or PostgreSQL) and exposes a loopback
RESP2 store endpoint on `127.0.0.1:6380` by default. Clients connect directly to the selected
`serve-realm` game listener (D2GS) after joining.

Use only a trusted private network and unique test passwords. Never connect to official networks
or reuse official accounts, passwords or keys. Protect the loopback store endpoint, database and
backups as you would passwords.

### Start a private realm on loopback

Start `d2-gateway` first with a local database file (or PostgreSQL). It opens the loopback store
endpoint on `127.0.0.1:6380` (configurable with `--store-bind IP:PORT`).

```sh
d2-gateway --database realm.redb
```

In a second terminal, launch `d2-server serve-realm` against the gateway's store endpoint with
the path to a licensed legacy installation.

```sh
d2-server serve-realm --data-dir "/path/to/Diablo II" --store 127.0.0.1:6380 \
  --listen 127.0.0.1:4000 --gsid 1 --game-id 1 --game-count 100 \
  --game-slots 4 --seats 8 --live-world --write-saves --exit-on-input-end
```

The backend's `--advertise IPV4:PORT` defaults to its bound IPv4 endpoint. MCP returns only the
game IP, so configure the client and gateway for the same game port. Use `--huffman` on
`serve-realm` for direct clients expecting Huffman framing. Raw is the default.

Give each active backend a distinct nonzero `--gsid` and a disjoint range of consecutive game IDs
within 1–65534. The example allocates IDs 1 through 100. Once it has used all 100, the host
exits when the last game closes. It allows four simultaneous games and eight seats per game. By default
`--game-count`, `--game-slots` and `--seats` are each one. Live worlds support 1–64 slots and
1–8 seats. `--live-world` is the default. `--admission-probe` selects the separate admission
exercise and cannot be combined with it.

### Store and saves

`serve-realm` connects over plain loopback TCP to the gateway's RESP2 store endpoint (`--store`,
default `127.0.0.1:6380` on `d2-gateway`). Keep the endpoint restricted to local host processes.
`d2-gateway` implements the exact RESP2 subset used by the realm and runs matched transactions
as native Rust operations.

The game host loads saves read-only by default. With `--write-saves`, it submits changed saves at
periodic checkpoints and session end. The store compares both the previous bytes and revision
before replacing a save, incrementing its revision and marking it dirty. A stale write cannot
replace a newer save. `serve-realm` does not write local `.d2s` files. Legacy characters saved in
versions 0x5C through 0x5F are validated on entry and upgraded to version 0x60 on the first
successful checkpoint or departure save when `--write-saves` is enabled.

### Stop and restart

Stop the game hosts **before** stopping `d2-gateway`. Let players leave, then close the game host's
standard input with `--exit-on-input-end` enabled, or use `--exit-after SECONDS`, and let it
finish draining saves before stopping the gateway.

### Optional Stone of Jordan event

By default realm sales do not trigger Diablo Clone. To participate, add `--soj-threshold N` to
the game host above. For example, use `--live-world --write-saves --soj-threshold 10` for a cycle
of ten sales. Use the same threshold (1–4294967295) on all participating hosts. The first sale
of a cycle fixes its threshold until the cycle ends. The admission probe and read-only hosts
cannot participate.

Participating vendors consume each Stone of Jordan sold to them, preventing buyback. The seller's
inventory and the shared count commit together in the realm store before the count is broadcast. A retry
of the same sale cannot count twice. On participating hosts, a vendor sale ends the seller's
command batch for that frame. A Stone sale holds later commands, the vendor acknowledgement,
payment and any overflow gold until the store confirms the write. Heartbeats still count during
the wait. Other players keep playing. Each new confirmed sale advances the character revision
even if the seller picked up the ring after the last save and already held the maximum gold.
An identical retry of that sale reuses its receipt.
If the host cannot confirm the sale, it disconnects the seller without writing a separate
save. Rejoining loads the stored character. Progress since the last confirmed save may be lost.
The sale history does not expire, so allow space for it to grow.

Classic and Expansion, Ladder and non-Ladder, and Hardcore and Softcore have separate counts.
All difficulties within a group share the cumulative count. At a threshold, only populated
Expansion Hell games in that group can announce a walk. The next eligible SuperUnique becomes
Diablo Clone once per game. New games start at the current count. When the first player enters
an empty Expansion Hell game, the host reads the current walk number before finishing the load.
Delayed sale counts still arrive in order. Only later thresholds can trigger a walk in that game.

The loopback tests cover a sale reaching games on two hosts with a count in Normal and a walk
in Hell. The remote Hell player then visits the Cairn Stones and checks for Diablo Clone. The
threshold and grouping rules are private realm policy. The tests do not establish how official
realms handled the event.

## Data options

Supply `--data-dir` to choose an installation or a complete extraction. The server recognizes D2R
by `.build.info` or `data/global/dataversionbuild.txt`. Other explicit paths select classic archives.
Use `--data legacy` or `--data d2r` to force a layout. Without a path, Windows checks the current
user and machine uninstall entries for Diablo II Resurrected in both registry views, then the
Program Files folders. It skips stale entries. Legacy mode and realm hosting always require a path.

In 1.14d compatibility mode the server reads D2R base tables from `data/global/excel/base/` and sound tables
from `data/global/excel/`. For installed storage it verifies the contents against the archive keys.
Run `check-data --data d2r --d2r-report` to see conversions. Messages and saves retain their 1.14d
layouts. A value that needs a wider field stops the load with an error.

- **Build selection.** The server checks `data/global/dataversionbuild.txt` against builds 93847 and
  95032. A missing file fails the load. Where supported, `--d2r-unverified-build` allows conversion
  of another build with a warning. `serve-tcpip` rejects that option.
- **Table overrides.** Use `--config-dir` or `--mod-dir` with a flat folder of raw text tables or
  an extracted tree. A tree takes precedence over flat files. The loader checks `data/global/excel/`
  first, then `data/global/excel/base/` for D2R. Base data supplies missing tables and other resources. One legacy override triggers recompilation of the full table set so that cross-table
  row indices agree. Row and tile checks still apply.
- **Save layout.** A character saved with `--data d2r` gets a `<save>.layout` marker. Unmarked saves
  use the legacy layout. A dangling marker link is an error. The loader requires a matching layout.
  Both `--save-out` and `--paired-save-out` require an unused output and marker path. Each input
  keeps its marker path even when the marker is absent. This includes the peer save and the fresh
  character template. The host publishes the D2R marker just before the snapshot. If an interruption
  leaves a marker without a save, choose a fresh output path.
  In-place saves keep their existing layout. The realm store has no layout field, so `serve-realm`
  requires legacy data.

## Native D2R hosting

Choose the mode before starting the host. A listener serves one protocol. To run both modes at
once, start separate processes on different ports. These examples use the same local installation.

```powershell
# 1.14d with converted tables
.\d2-server.exe serve-tcpip -ip 127.0.0.1:4000 --data d2r --data-dir "D:\Games\Diablo II Resurrected"

# Native expansion game created by the first hosting client
.\d2-server.exe serve-tcpip -ip 127.0.0.1:4001 --d2r --data-dir "D:\Games\Diablo II Resurrected"
```

In open games use `serve-tcpip` or `serve-control` with `--d2r`. It selects the installed top-level
`data/global/excel/` text tables and native strings. Use a licensed installation or a complete
extraction of **build 93847 or 95032**. The host checks `data/global/dataversionbuild.txt`.
Windows discovery also works with `--d2r`. On other platforms supply `--data-dir`.
The switch implies `--data d2r` and rejects `--data legacy`, `--mod-dir`, `--config-dir`,
`--d2r-unverified-build` and `--classic`. A client creating a game must request expansion.
Without the switch, automatic discovery and `--data d2r` keep the 1.14d rules, messages and saves.
`check-data --d2r-report` describes that conversion only.

For successive native games, run `d2-server serve-control --d2r --data-dir /path/to/D2R`.
Check for `"data":"d2r-native"` and the expected `data_build` in `ready`. Then send a line such as

```json
{"cmd":"host","listen":"127.0.0.1:4001","game":{"name":"Native","difficulty":"normal","hardcore":false,"classic":false,"terror_zones":true,"creator":"MyHero"}}
```

Wait for `listening` before connecting. The mode stays fixed across `stop-host` and subsequent
`host` commands. See the [control channel](README.md#a-warm-host-for-a-launcher) for event details.

### Connection requirements

Use a client that implements this project's native extensions. Retail D2R client compatibility
has not been established. Before the greeting, compression, login or save upload, the host
offers a profile (kind 1), the client selects it (kind 2) and the host returns the result
(kind 3). Each step uses a 24-byte, little-endian `D2RX` block. The peer must match
**all** of the following fields.

| Field | Required value |
| --- | --- |
| Protocol | 1 |
| Data build | The host's exact build, even when both builds are supported |
| Save version | 105 |
| Capabilities | `0x1f` for character saves or `0x5f` with [shared stash](#shared-stash-on-build-95032) |
| Wire layout | 2 |

Result 0 accepts the selection. Mismatch codes 1 through 5 correspond to the fields above in
order. A malformed exchange, timeout or mismatch closes the connection. There is no capability
subset or fallback to 1.14d. After acceptance the usual open-game greeting and login follow.

## Shared stash on build 95032

Use `--d2r --shared-stash` on `serve-tcpip`, `serve-control` or `serve-realm` with a matching client.
Both ends must select build 95032 and capabilities `0x5f` before login. A client that supports
only character saves cannot join that listener. Keep backups of both files before playing.

In TCP/IP games each player, including a guest, supplies an initialized v105 character and
the corresponding account stash. When no stash exists yet, the client can send a new empty
one. The host checks five shared 10×10 pages, a materials page and a Chronicle section.
It preserves the Chronicle and extra header data across transfers. Each player receives
only their own files. The host sends a checkpoint on admission, after accepted storage
changes, every 750 simulation frames and when a peer leaves. A clean departure sends a
final checkpoint before the end of the session.

The file stream uses opcode `0xe5`, an unsigned one-byte payload length and a one-byte
new-file flag. Send the character first, then each complete stash section as its own file.
Set the flag on the first part of each file, use parts of up to 255 bytes and finish the
stream with a single zero-length part with the flag clear. Requests, results and checkpoint
confirmations use `0xe6`. A successful result refers to the current generation. Its successor
checkpoint advances the generation. A client must validate the complete pair and its
confirmation before replacing either file. Preserve the previous pair on any interruption
and do not overwrite files changed by another process during the session.

Open the town stash before sending item, sorting or gold requests. The personal stash has
a 10×10 grid. Each ordinary shared page holds up to 2,500,000 gold. The materials page
holds one stack per eligible base item, up to 99 units per stack. Automatic deposit uses
the installed material flags. An incompatible stack, a full destination or a stale
generation can prevent a transfer. Restricted pages permit withdrawals only.

For realm storage also use `--live-world --write-saves` with a compatible gateway.
The server loads the account stash through the gateway for the character's hardcore
and ladder settings. Realm clients never supply either file. The store must support
`D2PAIR.LOAD1`, `D2PAIR.SAVE1` and `D2PAIR.SOJ1`. The latter two check the previous
character and stash together before committing their replacements. On a conflict or
unconfirmed write, reconnect to reload the authoritative pair. Do not mix this store with
a character-only realm for the same accounts.

## Native TCP/IP saves

When a Warlock joins a native edition 3 game, `serve-control --d2r` reports `"class":"warlock"`
in the player join event.

In the default character-only mode, back up the character before playing. Each peer uploads **one initialized edition 3 v105
character** and receives that character back. All eight classes can join, including Warlock.
Earlier editions, other save versions and characters still marked new are refused. The host
checks the file size and checksum, character name, hardcore status and difficulty unlocks.
Use the saved name (1 to 15 UTF-8 bytes) and match the game's hardcore setting.
Dead hardcore characters cannot join. The client owns the file. The host writes no character
files. For paired saves see [shared stash](#shared-stash-on-build-95032).

The host restores equipment, belt, cursor, backpack, cube, personal stash, at most one corpse
and mercenary equipment. An Iron Golem item requires the corresponding skill. Items must fit
the native grids and field widths and survive conversion to live items and back. Overlaps,
unsupported storage pages, inconsistent counts, nested socket fillers and unrepresentable
stats can prevent admission. A checkpoint updates the uploaded character with live progress,
skills, stats and item changes, then checks the encoded save by reading it back.

The 16 hotkeys and selected skills track the owning items across inventory changes, weapon
ordering and trade rollback. Checkpoints resolve owners against the saved item order, excluding
the cursor. A missing hotkey owner becomes index zero. Native saves retain the 15-bit skill ID
and hand flag. The host skips hotkey messages for IDs outside the skill table or the 12-bit
message field. New bindings require a valid slot and a skill available from the specified owner.

Native uploads and returns accept saves from 1 to 1,048,575 bytes.
For routine checkpoints the host sends one 255-byte part per eligible flush, with a shorter
final part when needed. A newer checkpoint restarts the transfer. The host validates the
complete quest save before queuing its parts. Leave and shutdown send the entire final save in
one terminal write job. Classic uploads must stay below 8,192 bytes and classic returns still
skip five flushes before each part.

If the host cannot produce a native checkpoint or final save, it logs the error and closes that connection
without sending a stale replacement or the normal exit byte (`0x06`). Other players continue
even if the failed connection created the game. In that case the game ends when the last player
leaves. Keep the last complete, validated save if a return is interrupted. A control-channel
`save` event reports a queued return and cannot confirm that the client stored it.

## Native Warlock

The server handles demon summons and commands, Blood Oath damage sharing, Levitation Mastery
weapon requirements, weapon attacks, hexes, Psychic Ward, Eldritch Blast, Miasma, sigils,
Abyss and fire attacks including delayed Apocalypse impacts. Bind Demon checks a living
target's eligibility, range and capture chance during the channel. A successful bind transfers
the monster to the caster in the running game.

Native peers receive demon rosters and refresh them on entry and act changes. Successful
Engorge, Consume and Bind Demon casts also generate one-time events for the caster and nearby
observers. Joining later does not replay those casts.

Every edition 3 save needs a complete demon section, even when empty. Only a Warlock can have
a populated one. The host validates its structure and retains the uploaded monster record and
stat bytes as opaque data. It neither recreates that pet from the record nor writes live bind,
replacement or removal decisions into it. A new bind therefore does not persist across games.

These mechanics use installed formulas and inferred behavior. Sigil timing and replacement,
the Death threshold and damage scaling, and Abyss pull movement remain unverified.

## Native Terror Zones

Native edition 3 games (`--d2r`) use the installed offline calendar in
`data/hd/global/excel/desecratedzones.json`. A loose extraction without that file logs a warning
and runs with zones disabled. An installed archive missing the file or an invalid calendar fails
the load. Classic games, including those using `--data d2r`, skip this feature.

The host uses UTC, the game's difficulty and ladder setting, and the calendar's `rotw` rules.
Outside a matching time window the zone stays inactive. There is no fallback to another schedule.
The game creator chooses whether to request Terror Zones. The host checks the creator's
uploaded character for completion of Eve of Destruction on the selected difficulty. The
setting and the eligibility decision last for that game. Guests, later quest completion
and rotation boundaries cannot turn a disabled game on.

- In a named game, use `serve-tcpip --d2r --game-name Native --terror-zones on` or
  `--terror-zones off`. Omission requests zones. The first accepted character login
  determines whose save to check, even if a guest finishes uploading first.
- With `serve-control --d2r`, set the Boolean `game.terror_zones` per host command.
  It defaults to true. A launcher can supply `game.creator` with the selected character's
  name (1 to 15 UTF-8 bytes). Zones remain inactive until that character enters. Omit
  the name to use the first accepted character login. Local character names identify
  the intended save without authenticating the person connecting.
- When the client creates the game, use `NewGame::with_d2r_terror_zones(bool)` after
  negotiation. Native layout 2 uses byte 43 of the 46-byte open request. Zero disables
  zones, one requests them, and any other value closes the connection before creation.
  This project's request keeps bytes 21 through 36 for the character name. Its format
  differs from the retail native request. Classic games continue to ignore byte 43.

The capability mask advertises support even when the creator selects off. A layout 1
peer fails negotiation before login. In a disabled game every admitted native client
gets an inactive `0xE0` with zero group, zero expiration and no levels.

Each active slot uses the reference player's level at the time the zone starts in the game.
Initially this is the creator. If that player leaves, the current slot keeps its level. At the
next rotation the longest-connected eligible player takes over. Without one, the slot stays
clear until the next rotation. Only eligible new spawns receive the current zone's level,
experience and player-count scaling. A rotation leaves existing monsters unchanged.

Native clients receive the full zone on admission and at rotation, including an empty list when
inactive. The event identifies a named group by its first nonzero level ID and lists every level
in calendar order.

### Herald encounters and Sunder Charms

In Hell, a player-credited kill in a populated, non-town room of an active Herald group can
trigger a unique leader. The victim must be hostile. Summoned monsters, kills without experience
credit and Heralds themselves are excluded. The host combines level completion using the
calendar's group weights and rolls the next tier's configured chance on eligible kills.
Without a matching group or tier curve there is no roll.

A successful roll with an eligible monster class reserves one encounter across the game.
Further kills count toward progress but cannot trigger another roll while placement is pending.
After 125 frames (five seconds) the host tries to place the leader at or near the kill site.
The room must still be occupied
and active. Blocked placement or an inactive room costs no tier. Successful placement resets
the group's kill count and advances the game-wide tier from 1 through 5, repeating tier 5.
Rotation clears kill counts and pending placement while preserving the tier.

Completion and placement are approximations. The host estimates population from explored room
density or falls back to registered spawns. It prefers the victim's eligible class and can
substitute an ordinary class from the level's roster for an excluded monster or quest actor.
The delay and class selection are server choices. Exact encounter rates are unverified.

The leader gains life and damage after unique modifiers and keeps its bonuses when the room
reopens. Its tier can raise the treasure class lookup level and enable extra rolls for latent
Sunder Charms. This bonus leaves the item level unchanged. The charms still require item level
75 and a successful roll. Ordinary unique grand charm rolls can also yield latent Sunders
outside Terror Zones. A Herald kill never guarantees a charm.

## Native Assassin finishers

An Assassin in a native game can use Mosaic in a three-socket claw. Insert Mal, Gul and Amn
in that order. Crafting follows the installed recipe and the game's ladder rules. Builds 93847
and 95032 disable new ladder crafting. A valid saved Mosaic keeps its roll.

Each active Mosaic adds two Martial Arts ranks and a 50% chance to keep charges. Two active
claws raise the chance to 100%. Each landed finishing hit makes one decision for all active
charge styles. A successful preservation roll refreshes the charges. Otherwise the finisher
spends the amount in its skill row, normally one charge per style. Dragon Talon resolves each
kick separately. Only the equipped weapon set contributes.

## Native Colossal Summit

In a Hell game with an edition 3 character, collect the five different statues from the act
bosses. Both ordinary and terrorized bosses can drop them. In Harrogath, transmute the five
statues together in the Horadric Cube. A successful transmutation consumes them and opens a
permanent red portal to the Colossal Summit. Players share one portal pair per game.

Use the altar to awaken the three Ancients. If a player joins while an Ancient is alive,
the server removes the encounter's monsters without granting rewards and resets the altar
and statues. Use the same portal and activate the altar again. Leaving the area does not
restart the fight. Once the last Ancient dies, the encounter is complete for that game.

Only the last Ancient drops a Colossal Jewel. Each of that Ancient's two rewards has the
same chance to drop.

| Last Ancient | Possible rewards |
| --- | --- |
| Talic | Defender's Bile or Defender's Fire |
| Madawc | Guardian's Light or Guardian's Thunder |
| Korlic | Protector's Stone or Protector's Frost |

These jewels require level 75. A character can equip one at a time, including equipment in
the alternate weapon set. The host applies the socket bonuses and checks the jewel's spell
trigger when the wearer is hit.

## Native monster status

In negotiated `--d2r` games, the server sends `MonsterStatus` (`0xE3`) after assignment and
whenever the monster's level or effective immunity mask changes. Each update carries the unit
ID, level and six immunity bits in physical, magic, fire, lightning, cold and poison order.
Only assigned monsters known to the player in the current or adjacent rooms qualify. Leaving
visibility stops updates. Reassignment sends a fresh status. Two players can see different
immunities on the same monster because the server applies each observer's Sunder and passive
effects along with the monster's active bonuses and penalties. Resistance pierce alone cannot
break immunity. Classic sessions, including `--data d2r`, keep the original message stream.

For owned hirelings in negotiated `--d2r` games (`CAP_HIRELING_SPEEDS`), the server keeps the
regular monster assignment packet (`0xAC`) unchanged and sends `HirelingSpeeds` (`0xE7`) right
after assignment and whenever the hireling's base speed changes (only to players that still see
the hireling). Each seven-byte frame carries the unit ID plus two unsigned 8-bit values derived
from base stats and equipped gear only (excluding temporary buffs and debuffs): `attack_speed`
(`100 - WSM + diminished(gear IAS)`, clamped to `u8`) and `cast_speed` (`100 + diminished(gear
FCR)`, clamped to `100..=175`, calculated only for Act III Iron Wolf hirelings and always `0` for
all other hireling types). Unowned NPCs and classic sessions never emit `0xE7`.

## Modular mod system (`--mods-dir`)

Pass `--mods-dir PATH` on any `d2-server` subcommand (`serve-tcpip`, `serve-control`, `serve-realm`,
`serve-character`, `check-data`) to load modular mod packages (`<mod>/mod.toml`) powered by `d2-mod`.
Pass `--no-mods` to disable modular mod loading even when `--mods-dir` is supplied. Unlike `--mod-dir`
(which replaces whole `.txt` files and is excluded under `--d2r`), `--mods-dir` works across all data
layouts (`--data legacy`, `--data d2r`, and `--d2r` native mode) and composes multiple mods cleanly
across three tiers:

1. **Keyed data patches (`mod.toml`):** `[[data_patches.tables]]` and raw asset overrides run through
   `asset.read_raw` and `table.parse_tsv` before Excel `.txt` tables are compiled into `.bin`,
   allowing multiple mods to edit different rows or columns of the same table without clobbering.
2. **Sandboxed Wasm plugins (`wasmi`):** Core Wasm modules run with deterministic fuel metering and
   memory caps, registering callbacks on any hook ID by name using the shared `d2r_host` / `d2r_mod_*`
   ABI.
3. **Native Rust plugins (`d2_mod::ModPlugin`):** Compiled-in plugins share the same deterministic
   `(Phase, priority, registration_seq)` hook registry with zero serialization overhead.

Both `d2-server --mods-dir` and `d2r-client --mods-dir` can point at the same `mods/` folder: each side
dispatches its own hooks and compiles identical merged Excel `.txt` tables, keeping gameplay over the
existing 1.14d wire protocol without adding custom opcodes. When no mods are loaded, every hook point
returns after a single relaxed-atomic check (`d2_mod::has_global_hooks()`), leaving unmodded 1.14d runs
bit-identical.

Server-authoritative hook IDs (in addition to `d2-mod`'s `asset.read_raw`, `table.parse_tsv`,
`lifecycle.startup`, `lifecycle.shutdown`, `lifecycle.world_enter`, `lifecycle.world_leave`, and
`lifecycle.frame_tick`):

| Hook ID | Fired at | Mutable fields / cancel effect |
| --- | --- | --- |
| `server.drop.roll` | Start of treasure-class drop roll | `magic_find`, `forced_quality`, `max_items`, `extra_picks`; cancel suppresses drop |
| `server.combat.hit` | After defensive reduction, before life loss | `phys`, `fire`, `light`, `cold`, `mag`, `pois`, `dmg_total`; cancel negates hit |
| `server.unit.killed` | On monster kill experience award | `base_experience`; cancel suppresses XP gain |
| `server.skill.cast` | Start of unit skill cast | `skill_level`; cancel refuses cast |
| `server.cube.transmute` | After Horadric Cube recipe match, before output spawn | Inspect `recipe_index` / `input_codes`; cancel blocks transmute without consuming inputs |

### Game commands from a mod

To let a Wasm plugin run game commands, add `permissions = ["world.command"]` at the top level
of the server's copy of `mod.toml`. A client cannot grant this permission. Commands can change
saved characters, so grant it only to mods you trust.

Only the host of an open native game can issue commands. The server refuses guests, realm games
and legacy 1.14d connections. The mod uses its existing negotiated `0xEC` channel.

In `d2r_mod_on_net_message`, call `d2r_host.world_command(player_id, request_id, ptr, len)`.
Pass the sender's player ID, a request ID of your choice and a buffer containing a UTF-8 JSON
object such as `{"op":"heal"}`. The command acts on the sender. Omit the `name` field.

| Return value | Meaning |
| --- | --- |
| `0` | The server copied and queued the request. |
| `-1` | The buffer is invalid or its length is outside 1–16,380 bytes. |
| `-3` | This callback already queued a command. |
| `-5` | The call is outside the permitted callback, the mod or sender lacks permission, the player ID differs from the sender's, or the reply export is missing. |

After the callback returns successfully, the server runs the queued command and calls the mod's
`d2r_mod_on_world_reply(player_id, request_id, ptr, len)` export with the same IDs and a JSON
result. Check `ok` for success and `error` for the reason a command failed. If the inbound
callback fails, the server discards the queued command.

Send `{"op":"commands"}` to discover the operations, their descriptions and the JSON schemas
for their arguments. Divide `life` and `max_life` by 256 to get hit points.

## Test and debug

Set `D2_SERVER_TIME_SCALE` (`1..=60`, default `1`) in automated tests to accelerate the virtual
25 Hz game clock and host socket poll intervals without changing gameplay timing tables or real
I/O deadlines (`STALL_REPORT_MILLIS`, admission and socket write timeouts stay on real time).
With `D2_SERVER_TIME_SCALE=10`, the 40 ms frame runs every 4 ms (250 Hz virtual) and lockstep
spacing scales proportionally. Leave the variable unset for real-time play.

Set `D2_SERVER_LOCKSTEP_FRAMES` for scripted clients that step the game with Ping/Pong exchanges.
If the three-node TCP/IP flush limit leaves a Pong queued, that client stays ready for the next
frame at the usual 42 ms spacing. Once the Pong is dispatched, the clock waits for another Ping.
When only some clients are ready, the clock gives the others 250 ms to catch up. After two seconds
with no clients ready, frames run freely. Leave the variable unset for the normal game clock.

With `serve-control --debug-commands`, the first player admitted to the game can also issue
chat commands. Enable this only on a trusted host. The privilege stays with the original host
and can change saved characters. Use `/devhelp` or `/debug` to list commands. Use `/god [on|off]`
(or `/godmode`), `/heal`, `/gold [amount]`, `/level <n>` to raise a level, `/respec` to refund
points, or `/killall` to kill hostiles in the current level. Other players cannot run these
commands. Realm hosts do not enable them.

Enable JSON debug commands with `serve-control --debug-commands`. Without the switch, the host returns `bad-command`. Debug commands use standard input and run on the next game frame after client input.

### Debug command contract

Start `d2-server serve-control --data-dir PATH --debug-commands` and host a game. A command is

```
{"cmd":"debug","id":ID,"op":OP,"name":NAME, ...}
```

`NAME` is a character loaded in the hosted game (compared without case). Unknown fields are ignored.

| `op` | Fields | Effect | Fields of the `debug` event |
| --- | --- | --- | --- |
| `spawn-monster` | `class`, `dx`, `dy` (default 0), `dead` (optional bool, default false) | places a monster of MonStats row `class` at a free spot near the player's subtile moved by (`dx`, `dy`); when `dead` is true, places it in `mode::DEAD` (12) as a corpse | `guid class mode x y level life max_life` (plus `corpse_selectable count guids` when `dead` is true) |
| `spawn-corpse` | `class` (default 5 `zombie1`), `dx`/`dy` (default 0) or absolute `x`/`y`, `count` (1 to 64, default 1) | spawns `count` grounded dead monster corpses (`mode::DEAD` = 12, `life` = 0, full `max_life`, live collision removed) scattered around the target subtile | `guid class mode x y level life max_life corpse_selectable count guids` |
| `spawn-item` | `code` (1 to 4 letters or digits), `quality` (`low`, `normal`, `superior`, `magic`, `set`, `rare`, `unique`, `crafted` or 1 to 8; default `normal`), `level` (default 0: the area's monster level) | drops the item at the player | `guid code x y` |
| `warp` | `level` | moves the player to the level the way a waypoint does: the same act at once, another act at the next act change | `guid act level x y life max_life` |
| `player` | | reports the player | `guid act level x y life max_life` |
| `monster` | `guid` | reports a monster of the game | `guid class mode x y level life max_life` |

A command that ran answers `{"event":"debug","id":ID,"ok":true, ...fields}`, with numbers as JSON numbers and
`code` as a string. `life` and `max_life` are the hit point stats as stored (the value times 256). Failures are
`error` events: `bad-command` for a missing or bad `op` or field, `idle` when no game is hosted, and `debug`
when the game cannot run it (no such player, an unknown monster class, no world yet, no item created, the game
ended before the command ran). A command for a player who has not joined is answered at once; the others wait
for the game's next frame, which runs while a client is connected.

The TCP/IP tests that drive it (the game clients over TCP/IP, the commands on standard input) need the game data:

```
D2_SERVER_TEST_DATA=... cargo test --release --locked --test tcpip_host debug_commands:: -- --ignored --test-threads=1
```

## Realm login proof

Pass `--realm-proof-cert PATH` and `--realm-proof-key PATH` to `serve-realm`, `serve-tcpip`, or `serve-control`
to require a TLS 1.3 (`ALPN = "d2-realm-proof/1"`) `D2RX` (`CAP_REALM_PROOF`) + v2 `0xED` login proof
verified by the embedded `bnet-crypt-vm` before any D2GS `0xAF` greeting or `0x68` join. Without those
switches, stock 1.14d and standard native connections remain byte-identical.

| Option | Meaning |
| --- | --- |
| `--realm-proof-cert PATH` | PEM certificate chain for the TLS 1.3 listener (paired with `--realm-proof-key`). |
| `--realm-proof-key PATH` | PEM private key for the TLS 1.3 listener. |
| `--realm-proof-bans PATH` | Optional text file of 64-hex-character `user_hash` entries (one per line, `#` comments allowed) refused at login. |
| `--realm-proof-ttl SECS` | Challenge lifetime in seconds (default `30`). |
| `--realm-proof-login-limit N` | Maximum concurrent in-flight proof handshakes (default `16`). |
| `--realm-proof-require-rotw` | (`serve-realm` only) Reject logins lacking the `ROTW_DLC` entitlement at the `0xED` handshake. |

Each verified `user_hash` holds at most one active session on the host; a duplicate login while a session
is active is rejected with `DuplicateIdentity`. In native D2R mode, Classic (edition 1) and Expansion
(edition 2) games remain accessible without `ROTW_DLC`, while Reign of the Warlock (edition 3) games
require `ROTW_DLC` (both at `0xED` on hosted edition-3 TCP/IP games and at game claim on `serve-realm`).
