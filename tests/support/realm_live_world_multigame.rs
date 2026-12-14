//! Five game IDs share three realm slots. Each game has its own clock, seed
//! and unit counters. Clients must never see characters from another game.
//!
//! Duplicate names ignore case. Full slots block creation, and full or unknown
//! games refuse joins. A game closes immediately when the last player leaves,
//! freeing its slot while others continue. A never-joined game closes after
//! frame 1500. Heartbeats report active games and capacity.

use super::*;

const POOL_SLOTS: u32 = 3;
const POOL_IDS: u16 = 5;
/// Host frames the vacancy close may take: the 1500 frames of the window and some slack.
const VACANCY_BUDGET: u32 = 2_400;

const A1: CharacterFixture = CharacterFixture { name: "PoolAmber", ..PRIMARY_CHARACTER };
const A2: CharacterFixture = CharacterFixture { name: "PoolAsh", ..SECONDARY_CHARACTER };
const B1: CharacterFixture = CharacterFixture { name: "PoolBirch", ..PRIMARY_CHARACTER };
const B2: CharacterFixture = CharacterFixture { name: "PoolBrook", ..SECONDARY_CHARACTER };
const C1: CharacterFixture = CharacterFixture { name: "PoolCedar", ..PRIMARY_CHARACTER };
const D1: CharacterFixture = CharacterFixture { name: "PoolDune", ..SECONDARY_CHARACTER };
const A3: CharacterFixture = CharacterFixture { name: "PoolAlder", ..PRIMARY_CHARACTER };

/// One realm event of a game, decoded.
#[derive(Debug, PartialEq, Eq)]
enum Change {
    Population(u32),
    Member { flag: u32, players: u32, name: String },
    Close,
}

fn game_changes(redis: &mut FixtureStore, game_id: u16) -> Vec<Change> {
    let events = realm_game_events(redis, game_id);
    let word = |frame: &[u8], at: usize| u32::from_le_bytes(frame[at..at + 4].try_into().unwrap());
    let sequences: Vec<u32> = events.iter().map(|frame| word(frame, 4)).collect();
    assert!(sequences.windows(2).all(|pair| pair[0] < pair[1]), "game {game_id} event order {sequences:?}");
    events
        .iter()
        .map(|frame| match frame[2] {
            0x23 => {
                assert_realm_close_frame(frame, word(frame, 4), u32::from(game_id));
                Change::Close
            }
            _ => {
                let name = frame[28..].split(|&byte| byte == 0).next().unwrap_or_default();
                match (word(frame, 8), name.is_empty()) {
                    (0, true) => Change::Population(word(frame, 16)),
                    (flag, _) => Change::Member {
                        flag,
                        players: word(frame, 16),
                        name: String::from_utf8_lossy(name).into_owned(),
                    },
                }
            }
        })
        .collect()
}

fn joined(players: u32, character: CharacterFixture) -> [Change; 2] {
    [
        Change::Population(players),
        Change::Member { flag: 1, players, name: character.name.into() },
    ]
}

fn left(players: u32, character: CharacterFixture) -> [Change; 2] {
    [
        Change::Population(players),
        Change::Member { flag: 2, players, name: character.name.into() },
    ]
}

/// Membership flag of the minute presence report of each member.
const PRESENT: u32 = 3;

/// Waits for the game's enter, leave and close events and compares them. The presence reports
/// in between must name only members of this game.
#[track_caller]
fn await_changes(redis: &mut FixtureStore, game_id: u16, expected: &[Change]) {
    let members: BTreeSet<&str> = expected
        .iter()
        .filter_map(|change| match change {
            Change::Member { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    let mut changes = Vec::new();
    let mut presence = Vec::new();
    let limit = Instant::now() + HOST_STARTUP_TIMEOUT;
    while Instant::now() < limit {
        (presence, changes) = game_changes(redis, game_id)
            .into_iter()
            .partition(|change| matches!(change, Change::Member { flag: PRESENT, .. }));
        if changes.len() >= expected.len() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(changes, expected, "realm events of game {game_id}");
    for change in &presence {
        let Change::Member { name, .. } = change else { unreachable!() };
        assert!(members.contains(name.as_str()), "game {game_id} reported {change:?} present");
    }
}

/// A client of one game with every frame it read.
struct Player {
    seat: Seat,
    character: CharacterFixture,
    game: u16,
    log: Vec<Vec<u8>>,
}

/// One host frame for every player, across games: each writes 0x6D, then each reads through
/// its 0x8F.
fn step(players: &mut [&mut Player]) {
    for player in players.iter_mut() {
        player.seat.ping_sent = Instant::now();
        player.seat.send(&ADMISSION_PING);
    }
    for player in players.iter_mut() {
        loop {
            let frame = next_frame(&mut player.seat.wire)
                .unwrap_or_else(|| panic!("{}: server closed the stream", player.seat.name));
            let done = player.seat.handle(&frame);
            player.log.push(frame);
            if done {
                break;
            }
        }
        player.seat.exchanges += 1;
    }
}

fn steps(players: &mut [&mut Player], count: u32) {
    for _ in 0..count {
        step(players);
    }
}

fn until_all_ready(players: &mut [&mut Player]) {
    for _ in 0..400 {
        if players.iter().all(|player| player.seat.ready && player.seat.position().is_some()) {
            for player in players.iter_mut() {
                player.seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
            }
            return;
        }
        step(players);
    }
    panic!(
        "no 0x04: {:?}",
        players.iter().map(|player| player.seat.summary()).collect::<Vec<_>>()
    );
}

/// No frame a client read names a character of another game.
fn assert_no_foreign_names(player: &Player, everyone: &[(CharacterFixture, u16)]) {
    for (character, game) in everyone {
        if *game == player.game {
            continue;
        }
        let name = character.name.as_bytes();
        let leaked = player.log.iter().position(|frame| frame.windows(name.len()).any(|bytes| bytes == name));
        assert!(
            leaked.is_none(),
            "{} (game {}) read {} of game {game}: {:02x?}",
            player.seat.name,
            player.game,
            character.name,
            leaked.map(|at| &player.log[at])
        );
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_live_pool_hosts_concurrent_games_with_their_own_units_and_reaps_each_alone() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = (nonce & 0x3fff_ffff) + 0x4000_0000;
    let sequence = std::cell::Cell::new((nonce.rotate_left(11) & 0xffff_ff00).max(256));
    let next_sequence = || {
        sequence.set(sequence.get() + 1);
        sequence.get()
    };
    let first_id = 40_000 + ((nonce >> 8) % 10_000) as u16;
    let [game_a, game_b, game_c, game_d, game_e] = [0, 1, 2, 3, 4].map(|n| first_id + n);
    let account = |character: CharacterFixture| format!("p{nonce:08x}{}", character.name.to_ascii_lowercase());
    for character in [A1, A2, A3, B1, B2, C1, D1] {
        let account = account(character);
        let save = live_save(character, ALPHA_STATS, &[belt_potion(0), belt_potion(1)], &tables);
        let save_key = format!("realmd:char:{account}:{}", character.name);
        let version_key = format!("realmd:charver:{account}/{}", character.name);
        redis.seed(&save_key, &save);
        redis.seed(&version_key, b"7");
    }

    let server_key = format!("realmd:gs:{gsid:x}");
    let queue = format!("realmd:gsq:{gsid:x}");
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(&data)
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(first_id.to_string())
        .arg("--game-count")
        .arg(POOL_IDS.to_string())
        .arg("--game-slots")
        .arg(POOL_SLOTS.to_string())
        .args(["--seats", "2", "--write-saves", "--live-world", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (mut server, address) = Host::spawn(command);
    let await_heartbeat = |redis: &mut FixtureStore, live: u32, full: bool| {
        let expected = realm_heartbeat_with_capacity(address, POOL_SLOTS, live, full);
        let limit = Instant::now() + HOST_STARTUP_TIMEOUT;
        let mut last = None;
        while Instant::now() < limit {
            last = redis.get(&server_key);
            if last.as_deref() == Some(expected.as_slice()) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("heartbeat {last:02x?}, expected live {live} full {full}");
    };
    await_heartbeat(&mut redis, 0, false);

    let create = |redis: &mut FixtureStore, name: &str| {
        let mut body = vec![0, 1, 0, 0];
        body.extend_from_slice(name.as_bytes());
        body.extend_from_slice(b"\0\0\0");
        let sequence = next_sequence();
        (redis.request(&queue, 0x20, sequence, &body), sequence)
    };
    let name_a = format!("PoolA{nonce:08x}");
    let (reply, seq) = create(&mut redis, &name_a);
    assert_realm_reply(&reply, 0x20, seq, 0, game_a);
    await_heartbeat(&mut redis, 1, false);
    // The realm-link adapter refuses a second game of a hosted name, in any case.
    let (reply, seq) = create(&mut redis, &name_a.to_ascii_uppercase());
    assert_realm_reply(&reply, 0x20, seq, 3, 0);
    let (reply, seq) = create(&mut redis, &format!("PoolB{nonce:08x}"));
    assert_realm_reply(&reply, 0x20, seq, 0, game_b);
    let (reply, seq) = create(&mut redis, &format!("PoolC{nonce:08x}"));
    assert_realm_reply(&reply, 0x20, seq, 0, game_c);
    await_heartbeat(&mut redis, 3, true);
    let (reply, seq) = create(&mut redis, &format!("PoolX{nonce:08x}"));
    assert_realm_reply(&reply, 0x20, seq, 3, 0);

    let join = |redis: &mut FixtureStore, character: CharacterFixture, game_id: u16| {
        let mut body = u32::from(game_id).to_le_bytes().repeat(2);
        body.extend_from_slice(character.name.as_bytes());
        body.push(0);
        body.extend_from_slice(account(character).as_bytes());
        body.extend_from_slice(b"\0\0");
        let sequence = next_sequence();
        (redis.request(&queue, 0x21, sequence, &body), sequence)
    };
    let seat = |redis: &mut FixtureStore, character: CharacterFixture, game_id: u16, players: &[Change]| {
        let (reply, seq) = join(redis, character, game_id);
        assert_realm_reply(&reply, 0x21, seq, 0, game_id);
        let wire = ready_realm_character(address, game_id, character);
        await_changes(redis, game_id, players);
        let mut player = Player { seat: Seat::new(character.name, wire), character, game: game_id, log: Vec::new() };
        player.seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
        send_join_act(&mut player.seat.wire);
        player
    };
    let mut events_a = Vec::from(joined(1, A1));
    let mut a1 = seat(&mut redis, A1, game_a, &events_a);
    let mut events_b = Vec::from(joined(1, B1));
    let mut b1 = seat(&mut redis, B1, game_b, &events_b);
    let mut events_c = Vec::from(joined(1, C1));
    let mut c1 = seat(&mut redis, C1, game_c, &events_c);
    events_a.extend(joined(2, A2));
    let mut a2 = seat(&mut redis, A2, game_a, &events_a);
    events_b.extend(joined(2, B2));
    let mut b2 = seat(&mut redis, B2, game_b, &events_b);
    until_all_ready(&mut [&mut a1, &mut a2, &mut b1, &mut b2, &mut c1]);
    // A full game refuses the join; its players keep stepping.
    let (reply, seq) = join(&mut redis, A3, game_a);
    assert_realm_reply(&reply, 0x21, seq, 1, game_a);
    steps(&mut [&mut a1, &mut a2, &mut b1, &mut b2, &mut c1], 50);

    // Each game numbers its players from its own counter: the first and second player of A
    // and B carry the same GUIDs, C's only player the first, and C sees no second player.
    let guids = [&a1, &a2, &b1, &b2, &c1].map(|player| player.seat.guid);
    assert_eq!(guids, [Some(1), Some(2), Some(1), Some(2), Some(1)], "player GUIDs per game");
    for player in [&a1, &a2, &b1, &b2] {
        assert_eq!(player.seat.joined.keys().copied().collect::<Vec<_>>(), [1, 2], "{}", player.seat.summary());
    }
    assert_eq!(c1.seat.joined.keys().copied().collect::<Vec<_>>(), [1], "{}", c1.seat.summary());
    assert!(c1.seat.player_creates.is_empty() && c1.seat.others_created.is_empty(), "{}", c1.seat.summary());
    // Equal saves in fresh worlds: each world numbers its items from its own counter.
    let items = |player: &Player| player.seat.owned.keys().copied().collect::<Vec<_>>();
    assert!(!items(&a1).is_empty(), "{}", a1.seat.summary());
    assert_eq!(items(&a1), items(&b1), "the first players' item GUIDs");
    assert_eq!(items(&a1), items(&c1), "the first players' item GUIDs");
    assert_eq!(items(&a2), items(&b2), "the second players' item GUIDs");

    // Both games have unsaved edits. B2's changed leave should checkpoint
    // B1 before the leave event, without touching A's matching seat.
    for (player, skill) in [(&mut a1, 40), (&mut b1, 40), (&mut b2, 103)] {
        player.seat.send(&ClientMessage::BindHotkey(c2s::BindHotkey {
            skill, left: false, hotkey: 0, item_id: u32::MAX,
        }).encode());
    }
    steps(&mut [&mut a1, &mut a2, &mut b1, &mut b2, &mut c1], 3);
    let version = |character: CharacterFixture| format!("realmd:charver:{}/{}", account(character), character.name);
    for character in [A1, B1, B2] {
        assert_eq!(redis.get(&version(character)).as_deref(), Some(b"7".as_slice()));
    }
    leave(&mut b2.seat);
    events_b.extend(left(1, B2));
    await_changes(&mut redis, game_b, &events_b);
    assert_eq!(redis.get(&version(A1)).as_deref(), Some(b"7".as_slice()));
    for (character, skill) in [(B1, 40u32), (B2, 103u32)] {
        assert_eq!(redis.get(&version(character)).as_deref(), Some(b"8".as_slice()));
        let saved = redis.get(&format!("realmd:char:{}:{}", account(character), character.name)).unwrap();
        assert_eq!(&saved[0x38..0x3c], &skill.to_le_bytes(), "{}", character.name);
    }
    steps(&mut [&mut a1, &mut a2, &mut b1, &mut c1], 10);
    leave(&mut b1.seat);
    events_b.extend(left(0, B1));
    events_b.push(Change::Close);
    await_changes(&mut redis, game_b, &events_b);
    await_heartbeat(&mut redis, 2, false);
    steps(&mut [&mut a1, &mut a2, &mut c1], 25);
    // A closed game refuses joins; a join reply names the requested game.
    let (reply, seq) = join(&mut redis, B1, game_b);
    assert_realm_reply(&reply, 0x21, seq, 1, game_b);

    // D takes B's slot with the next game ID and its own counters.
    let (reply, seq) = create(&mut redis, &format!("PoolD{nonce:08x}"));
    assert_realm_reply(&reply, 0x20, seq, 0, game_d);
    await_heartbeat(&mut redis, 3, true);
    let events_d = Vec::from(joined(1, D1));
    let mut d1 = seat(&mut redis, D1, game_d, &events_d);
    let ready_d = (0..400).find(|_| {
        step(&mut [&mut a1, &mut a2, &mut c1, &mut d1]);
        d1.seat.ready && d1.seat.position().is_some()
    });
    assert!(ready_d.is_some(), "{}", d1.seat.summary());
    d1.seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    steps(&mut [&mut a1, &mut a2, &mut c1, &mut d1], 25);
    assert_eq!(d1.seat.guid, Some(1), "D's first player: {}", d1.seat.summary());
    assert_eq!(d1.seat.joined.keys().copied().collect::<Vec<_>>(), [1], "{}", d1.seat.summary());
    assert_eq!(items(&d1), items(&a1), "D's first player numbers its items like A's first");

    // C closes; E takes its slot and nobody joins it: it closes on its vacancy frame while A
    // and D keep stepping.
    leave(&mut c1.seat);
    events_c.extend(left(0, C1));
    events_c.push(Change::Close);
    await_changes(&mut redis, game_c, &events_c);
    await_heartbeat(&mut redis, 2, false);
    let (reply, seq) = create(&mut redis, &format!("PoolE{nonce:08x}"));
    assert_realm_reply(&reply, 0x20, seq, 0, game_e);
    let created = Instant::now();
    // Every game ID is in use: the server is full while E lives and after it closes.
    await_heartbeat(&mut redis, 3, true);
    let vacated = (0..VACANCY_BUDGET).find(|frame| {
        step(&mut [&mut a1, &mut a2, &mut d1]);
        frame % 25 == 0 && !game_changes(&mut redis, game_e).is_empty()
    });
    eprintln!("live pool: E closed after {:?} ({vacated:?} frames of A and D)", created.elapsed());
    assert!(vacated.is_some(), "E never closed");
    await_changes(&mut redis, game_e, &[Change::Close]);
    assert!(created.elapsed() >= Duration::from_secs(55), "E closed after {:?}", created.elapsed());
    await_heartbeat(&mut redis, 2, true);
    let (reply, seq) = create(&mut redis, &format!("PoolF{nonce:08x}"));
    assert_realm_reply(&reply, 0x20, seq, 3, 0);
    steps(&mut [&mut a1, &mut a2, &mut d1], 25);

    let everyone = [(A1, game_a), (A2, game_a), (B1, game_b), (B2, game_b), (C1, game_c), (D1, game_d)];
    for player in [&a1, &a2, &b1, &b2, &c1, &d1] {
        assert_no_foreign_names(player, &everyone);
        assert!(
            player.log.iter().any(|frame| frame.windows(player.character.name.len()).any(|b| b == player.character.name.as_bytes())),
            "{} never read its own name",
            player.seat.name
        );
    }

    // The last leaves: with every game ID used and no game live, the server exits by itself.
    leave(&mut a2.seat);
    events_a.extend(left(1, A2));
    leave(&mut d1.seat);
    leave(&mut a1.seat);
    events_a.extend(left(0, A1));
    events_a.push(Change::Close);
    await_changes(&mut redis, game_a, &events_a);
    let mut events_d = events_d;
    events_d.extend(left(0, D1));
    events_d.push(Change::Close);
    await_changes(&mut redis, game_d, &events_d);
    let exited = Instant::now();
    while server.child.try_wait().unwrap().is_none() && exited.elapsed() < HOST_STARTUP_TIMEOUT {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(server.child.try_wait().unwrap().is_some(), "the server outlived its last game");
    stop(server, "pool");
    assert_eq!(redis.get(&server_key).unwrap(), realm_heartbeat_with_capacity(address, POOL_SLOTS, 0, true));
}

/// `--seats 1` with the live world: one player per game, a second join refused, the game and
/// the process end with the player's leave.
#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_live_pool_hosts_a_single_seat_live_game() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id().rotate_left(5);
    let gsid = (nonce & 0x3fff_ffff) + 0x4000_0000;
    let mut sequence = (nonce.rotate_left(13) & 0xffff_ff00).max(256);
    let game_id = 30_000 + ((nonce >> 8) % 9_000) as u16;
    let account = |character: CharacterFixture| format!("s{nonce:08x}{}", character.name.to_ascii_lowercase());
    for character in [A1, A2] {
        let account = account(character);
        redis.seed(
            &format!("realmd:char:{account}:{}", character.name),
            &live_save(character, ALPHA_STATS, &[], &tables),
        );
        redis.seed(&format!("realmd:charver:{account}/{}", character.name), b"7");
    }
    let server_key = format!("realmd:gs:{gsid:x}");
    let queue = format!("realmd:gsq:{gsid:x}");
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(&data)
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(game_id.to_string())
        .args(["--seats", "1", "--live-world", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (mut server, address) = Host::spawn(command);
    await_realm("single-seat registration", || {
        (redis.get(&server_key)? == realm_heartbeat(address, 0, false)).then_some(())
    });
    let mut body = vec![0, 1, 0, 0];
    body.extend_from_slice(format!("Solo{nonce:08x}").as_bytes());
    body.extend_from_slice(b"\0\0\0");
    sequence += 1;
    assert_realm_reply(&redis.request(&queue, 0x20, sequence, &body), 0x20, sequence, 0, game_id);
    let mut join = |redis: &mut FixtureStore, character: CharacterFixture| {
        let mut body = u32::from(game_id).to_le_bytes().repeat(2);
        body.extend_from_slice(character.name.as_bytes());
        body.push(0);
        body.extend_from_slice(account(character).as_bytes());
        body.extend_from_slice(b"\0\0");
        sequence += 1;
        (redis.request(&queue, 0x21, sequence, &body), sequence)
    };
    let (reply, seq) = join(&mut redis, A1);
    assert_realm_reply(&reply, 0x21, seq, 0, game_id);
    let wire = ready_realm_character(address, game_id, A1);
    await_changes(&mut redis, game_id, &joined(1, A1));
    let mut player = Player { seat: Seat::new(A1.name, wire), character: A1, game: game_id, log: Vec::new() };
    player.seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut player.seat.wire);
    until_all_ready(&mut [&mut player]);
    assert_eq!(player.seat.guid, Some(1), "{}", player.seat.summary());
    let (reply, seq) = join(&mut redis, A2);
    assert_realm_reply(&reply, 0x21, seq, 1, game_id);
    steps(&mut [&mut player], 25);
    leave(&mut player.seat);
    let mut events = Vec::from(joined(1, A1));
    events.extend(left(0, A1));
    events.push(Change::Close);
    await_changes(&mut redis, game_id, &events);
    let exited = Instant::now();
    while server.child.try_wait().unwrap().is_none() && exited.elapsed() < HOST_STARTUP_TIMEOUT {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(server.child.try_wait().unwrap().is_some(), "the server outlived its only game");
    stop(server, "single seat");
    assert_eq!(redis.get(&server_key).unwrap(), realm_heartbeat(address, 0, true));
}
