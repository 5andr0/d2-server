//! Two level-20 players declare hostility in town while a level-one player
//! watches. Both opponents must be at least level 9. Declaring hostility sets
//! both directions and sends event 3. Clearing it affects one direction and
//! sends event 4. Town prevents damage.
//!
//! In the Blood Moor, a kill produces a corpse, an ear and a 0x5A death
//! announcement naming both players. Back in town the opponents make peace,
//! exchange invitations and form a party visible to the observer.

use super::*;
use d2_gs::{movement::PlayerMessage, skill_casts::CastPacket};

pub(super) const KILLER: CharacterFixture = CharacterFixture {
    name: "PvpKiller",
    ..PRIMARY_CHARACTER
};
pub(super) const VICTIM: CharacterFixture = CharacterFixture {
    name: "PvpVictim",
    ..SECONDARY_CHARACTER
};
pub(super) const WATCHER: CharacterFixture = CharacterFixture {
    name: "PvpWatcher",
    ..SECONDARY_CHARACTER
};
pub(super) const LEVEL: u32 = 20;
/// Strength 500 and dexterity 100: the unarmed 1-2 at +500 percent is at least 6 points, 17
/// percent of it (261 in 1/256 units) is above the victim's single point of life.
pub(super) const KILLER_STATS: &[(u32, u32)] = &[
    (0, 500),
    (1, 15),
    (2, 100),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, LEVEL),
];
/// One point of life out of four, level 20.
pub(super) const VICTIM_STATS: &[(u32, u32)] = &[
    (0, 25),
    (1, 15),
    (2, 20),
    (3, 25),
    (6, 1 << 8),
    (7, 4 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, LEVEL),
];
pub(super) const UNIT_PLAYER: u32 = 0;
const BUDGET: u32 = 1500;
/// The route waypoint the fight happens at: a few cells into the Blood Moor.
pub(super) const FIGHT_WAYPOINT: usize = LIVE_ROUTE_MOOR_FROM + 3;

pub(super) fn leveled_save(character: CharacterFixture, stats: &[(u32, u32)], level: u8, tables: &ItemSaveTables) -> Vec<u8> {
    let mut bytes = live_save(character, stats, &[], tables);
    bytes[0x2b] = level;
    finalize_character_save(&mut bytes);
    bytes
}

pub(super) fn screen(action: u8, state: u8, guid: u32) -> Vec<u8> {
    let mut packet = vec![0x5D, action, state];
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

pub(super) fn party_command(action: u8, guid: u32) -> Vec<u8> {
    let mut packet = vec![0x5E, action];
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

pub(super) fn flags(unit: u32, other: u32, flags: u16) -> Vec<u8> {
    let mut out = vec![0x8C];
    out.extend_from_slice(&unit.to_le_bytes());
    out.extend_from_slice(&other.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out
}

pub(super) fn party(guid: u32, id: u16) -> Vec<u8> {
    let mut out = vec![0x8D];
    out.extend_from_slice(&guid.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out
}

/// An unknown waypoint GUID draws a response only during the hostility delay.
fn take_waypoint() -> Vec<u8> {
    vec![0x49, 0xEF, 0xBE, 0xAD, 0xDE, 1, 0, 0, 0]
}

/// The last 0x65 score of `guid` among `frames`.
fn last_score(frames: &[Vec<u8>], guid: u32) -> Option<i32> {
    frames
        .iter()
        .rev()
        .find(|f| f.len() == 7 && f[0] == 0x65 && f[1..5] == guid.to_le_bytes())
        .map(|f| i32::from(i16::from_le_bytes([f[5], f[6]])))
}

/// Player event (0x5A type 7) with color, GUID and code.
pub(super) fn event(frame: &[u8]) -> Option<(u8, u32, u8)> {
    (frame.len() == 40 && frame[..2] == [0x5A, 7]).then(|| (frame[2], u32::from_le_bytes(frame[3..7].try_into().unwrap()), frame[7]))
}

fn name_field(name: &str) -> [u8; 16] {
    let mut field = [0; 16];
    field[..name.len()].copy_from_slice(name.as_bytes());
    field
}

pub(super) struct Table<'a> {
    pub(super) killer: &'a mut Seat,
    pub(super) victim: &'a mut Seat,
    pub(super) watcher: &'a mut Seat,
}

impl Table<'_> {
    pub(super) fn exchange(&mut self) {
        exchange(&mut [&mut *self.killer, &mut *self.victim, &mut *self.watcher]);
    }

    /// The relation frames each seat read since the marks.
    pub(super) fn since(&self, marks: [usize; 3]) -> [Vec<Vec<u8>>; 3] {
        [
            self.killer.relations[marks[0]..].to_vec(),
            self.victim.relations[marks[1]..].to_vec(),
            self.watcher.relations[marks[2]..].to_vec(),
        ]
    }

    pub(super) fn marks(&self) -> [usize; 3] {
        [self.killer.relations.len(), self.victim.relations.len(), self.watcher.relations.len()]
    }

    /// Exchanges until `done`, the victim and the watcher following the killer unless `still`.
    pub(super) fn until(&mut self, what: &str, follow: bool, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..BUDGET {
            if done(self) {
                return;
            }
            if follow && let Some(at) = self.killer.position() {
                self.victim.approach(at, 3);
                self.watcher.approach(at, 5);
            }
            self.exchange();
        }
        panic!("{what}:\n{}\n{}\n{}", self.killer.summary(), self.victim.summary(), self.watcher.summary());
    }

    /// The killer runs the route from the waypoint nearest to it to `to`, the others following.
    pub(super) fn walk(&mut self, to: usize) {
        let here = self.killer.position().expect("placed");
        let from = (0..LIVE_ROUTE.len()).min_by_key(|&i| distance(cell(LIVE_ROUTE[i]), here)).unwrap();
        let points: Vec<usize> = if from <= to { (from..=to).collect() } else { (to..=from).rev().collect() };
        for index in points {
            let point = cell(LIVE_ROUTE[index]);
            self.until(&format!("route point {index} {point:?}"), true, |table| table.killer.approach(point, 2));
        }
    }

    /// Another attack can restart a swing before its damage frame. The victim
    /// sees both the targeted attack and the killer's return to Neutral.
    pub(super) fn fight(&mut self, what: &str) {
        enum Phase {
            Approach { retry_at: u32 },
            Swing,
            Dying,
        }

        let killer = self.killer.guid.unwrap();
        let victim = self.victim.guid.unwrap();
        let mut saw_attack = false;
        let mut phase = Phase::Approach { retry_at: 0 };
        self.victim.log = Some(Vec::new());
        self.until(what, false, |t| {
            for frame in t.victim.log.as_mut().unwrap().drain(..) {
                let Ok(ServerMessage::Cast(packet)) = ServerMessage::decode(&frame) else { continue };
                match packet {
                    CastPacket::OnUnit { unit_type: 0, unit_id, skill: 0, target_type: 0, target_id, .. } if unit_id == killer && target_id == victim => {
                        saw_attack = true;
                        phase = Phase::Swing;
                    }
                    CastPacket::PlayerHit { unit_type: 0, unit_id, hit_class, .. } => {
                        match PlayerMessage::of(hit_class) {
                            PlayerMessage::Neutral if unit_id == killer && matches!(phase, Phase::Swing) => phase = Phase::Approach { retry_at: 0 },
                            PlayerMessage::Death if unit_id == victim => phase = Phase::Dying,
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            if t.victim.dead() {
                return true;
            }
            if let Phase::Approach { retry_at } = phase
                && t.killer.exchanges >= retry_at
                && let Some(at) = t.victim.position()
                && t.killer.approach(at, 2)
            {
                t.killer.attack(UNIT_PLAYER, victim);
                // Allow a fresh approach if the order never started a swing.
                phase = Phase::Approach { retry_at: t.killer.exchanges + OWN_REPORT_GAP };
            }
            false
        });
        self.victim.log = None;
        assert!(saw_attack, "the victim saw no targeted melee attack from the killer");
    }
}

/// The arena flags of the 0x01 of an expansion game, and of a hardcore one.
const EXPANSION_ARENA: u32 = 0x0010_0004;
const HARDCORE_ARENA: u32 = 0x0000_0800;
const STATUS_HARDCORE: u8 = 0x04;
const STATUS_DIED: u8 = 0x08;

/// Three characters seeded into a throwaway store and seated in a realm game of their own: the
/// host, the store, the seats (killer, victim, watcher) and their accounts.
struct RealmTable {
    server: Host,
    redis: FixtureStore,
    game_id: u16,
    seats: [Seat; 3],
    accounts: [String; 3],
}

fn realm_table(hardcore: bool, label: &str) -> RealmTable {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u32 ^ std::process::id();
    let gsid = (nonce & 0x3fff_ffff) + 0x4000_0000;
    let mut sequence = (nonce.rotate_left(7) & 0xffff_ff00).max(256);
    let game_id = 55_000 + ((nonce >> 8) % 3_000) as u16;
    let seated = [
        (KILLER, KILLER_STATS, LEVEL as u8, format!("pvk{nonce:08x}")),
        (VICTIM, VICTIM_STATS, LEVEL as u8, format!("pvv{nonce:08x}")),
        (WATCHER, ALPHA_STATS, 1, format!("pvw{nonce:08x}")),
    ];
    for (character, stats, level, account) in &seated {
        let key = format!("realmd:char:{account}:{}", character.name);
        let version = format!("realmd:charver:{account}/{}", character.name);
        let mut save = leveled_save(*character, stats, *level, &tables);
        if hardcore {
            save[super::tcpip::SAVED_STATUS] |= STATUS_HARDCORE;
            finalize_character_save(&mut save);
        }
        redis.seed(&key, &save);
        redis.seed(&version, b"11");
    }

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
        .args(["--game-count", "1", "--seats", "3", "--write-saves", "--live-world", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    await_realm(&format!("{label} game server registration"), || redis.get(&format!("realmd:gs:{gsid:x}")));
    // Ladder, expansion, difficulty and hardcore, then the game name.
    let mut create = vec![0, 1, 0, u8::from(hardcore)];
    create.extend_from_slice(format!("Pvp{nonce:08x}").as_bytes());
    create.extend_from_slice(b"\0\0\0");
    let reply = redis.request(&queue, 0x20, sequence, &create);
    assert_realm_reply(&reply, 0x20, sequence, 0, game_id);
    sequence += 1;
    let mut ready = CHARACTER_READY;
    let arena = EXPANSION_ARENA | if hardcore { HARDCORE_ARENA } else { 0 };
    ready[2..6].copy_from_slice(&arena.to_le_bytes());
    let mut seats = Vec::new();
    for (character, _, _, account) in &seated {
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, sequence, &join);
        assert_realm_reply(&reply, 0x21, sequence, 0, game_id);
        sequence += 1;
        let mut peer = connect(address, false);
        send_realm_logon(&mut peer, 0, game_id, character.class_id, character.name);
        let mut answer = [0; CHARACTER_READY.len()];
        peer.read_exact(&mut answer).unwrap();
        assert_eq!(answer, ready, "{}: the readiness messages", character.name);
        let mut seat = Seat::new(character.name, peer);
        send_join_act(&mut seat.wire);
        seats.push(seat);
        let mut all: Vec<&mut Seat> = seats.iter_mut().collect();
        until_ready(&mut all);
    }
    RealmTable {
        server,
        redis,
        game_id,
        seats: seats.try_into().ok().expect("three seats"),
        accounts: seated.map(|(_, _, _, account)| account),
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_live_world_hostile_players_fight_drop_an_ear_and_party_after_peace() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let RealmTable { redis: _store, server, seats, .. } = realm_table(false, "pvp");
    let [mut killer, mut victim, mut watcher] = seats;
    let fails = play_pvp(&mut killer, &mut victim, &mut watcher, &data);
    leave(&mut watcher);
    leave(&mut victim);
    leave(&mut killer);
    stop(server, "pvp");
    assert!(fails.is_empty(), "{} failures:\n{}", fails.len(), fails.join("\n"));
}

/// A realm hardcore game: the victim's death writes its save with the hardcore and dead flags
/// to the store; its resurrect request (0x41) disconnects it (0xB0 and the end of the stream,
/// no exit byte), the others get its 0x5C and the "left" event, and the realm gets its leave.
#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_live_world_dead_hardcore_resurrect_request_disconnects() {
    let RealmTable { server, mut redis, game_id, seats, accounts } = realm_table(true, "hardcore");
    let [mut killer, mut victim, mut watcher] = seats;
    let members = [(KILLER, LEVEL as u8), (VICTIM, LEVEL as u8), (WATCHER, 1)]
        .iter()
        .zip(&accounts)
        .map(|(&(character, level), account)| RealmMember { character, account, level })
        .collect::<Vec<_>>();
    let changes = [
        (1, 1, members[0]),
        (1, 2, members[1]),
        (1, 3, members[2]),
        (2, 2, members[1]),
    ];
    assert_realm_membership(&mut redis, game_id, &changes[..3], false);
    let victim_guid = victim.guid.unwrap();
    let victim_key = format!("realmd:char:{}:{}", accounts[1], VICTIM.name);
    let mut table = Table { killer: &mut killer, victim: &mut victim, watcher: &mut watcher };
    for _ in 0..3 {
        table.exchange();
    }
    table.killer.send(&screen(4, 1, victim_guid));
    for _ in 0..6 {
        table.exchange();
    }
    table.walk(FIGHT_WAYPOINT);
    table.fight("the hardcore kill");
    let status = |redis: &mut FixtureStore| redis.get(&victim_key).map(|save| save[super::tcpip::SAVED_STATUS]);
    let mut stored = None;
    table.until("the stored death save", false, |_| {
        stored = status(&mut redis).filter(|status| status & STATUS_DIED != 0);
        stored.is_some()
    });
    assert_eq!(stored.unwrap() & (STATUS_HARDCORE | STATUS_DIED), STATUS_HARDCORE | STATUS_DIED, "the stored dead hardcore save");

    // The dead hardcore client asks to resurrect: the server disconnects it.
    let relation_marks = [killer.relations.len(), watcher.relations.len()];
    victim.send(&[0x41]);
    let frames = victim.drain_to_end();
    let opcodes: Vec<u8> = frames.iter().map(|frame| frame[0]).collect();
    assert_eq!(opcodes.last(), Some(&0xb0), "the dead hardcore client's 0x41: {opcodes:02x?}");
    assert!(!opcodes.contains(&0x06), "a disconnect sends no exit byte: {opcodes:02x?}");
    for _ in 0..100 {
        if killer.players_removed.contains(&victim_guid) && watcher.players_removed.contains(&victim_guid) {
            break;
        }
        exchange(&mut [&mut killer, &mut watcher]);
    }
    for _ in 0..4 {
        exchange(&mut [&mut killer, &mut watcher]);
    }
    let left_event = |seat: &Seat, mark: usize| {
        seat.relations[mark..].iter().any(|f| f.len() == 40 && f[..2] == [0x5A, 3] && f[8..24] == name_field(VICTIM.name))
    };
    for (seat, mark) in [(&killer, relation_marks[0]), (&watcher, relation_marks[1])] {
        assert!(
            seat.players_removed.contains(&victim_guid) && left_event(seat, mark),
            "{} after the disconnect: removed {:?}, relations {:02x?}",
            seat.name,
            seat.players_removed,
            &seat.relations[mark..]
        );
    }
    assert_realm_membership(&mut redis, game_id, &changes, false);
    let kept = status(&mut redis).expect("the victim's stored save");
    assert_eq!(kept & STATUS_DIED, STATUS_DIED, "the stored save keeps the dead flag after the disconnect");

    leave(&mut watcher);
    leave(&mut killer);
    stop(server, "realm hardcore");
}

/// The scenario on three seated players (the killer and the victim at level 20, the watcher at
/// level 1) in the Rogue Encampment: the failures, empty when every check held.
pub(super) fn play_pvp(killer: &mut Seat, victim: &mut Seat, watcher: &mut Seat, data: &std::ffi::OsStr) -> Vec<String> {
    let mut table = Table { killer, victim, watcher };
    for _ in 0..3 {
        table.exchange();
    }
    let killer_guid = table.killer.guid.expect("the own 0x59");
    let victim_guid = table.victim.guid.expect("the own 0x59");
    let mut fails: Vec<String> = Vec::new();

    // 1. The declaration in town: the hostile flag both ways to everyone, event 3 to the target.
    let marks = table.marks();
    table.killer.send(&screen(4, 1, victim_guid));
    table.until("the hostile declaration", false, |t| t.watcher.relations[marks[2]..].len() >= 2);
    for _ in 0..2 {
        table.exchange();
    }
    let [k, v, w] = table.since(marks);
    let declared = vec![flags(killer_guid, victim_guid, 8), flags(victim_guid, killer_guid, 8)];
    for (name, frames) in [("killer", &k), ("watcher", &w)] {
        if frames.iter().filter(|f| f[0] == 0x8C).cloned().collect::<Vec<_>>() != declared {
            fails.push(format!("{name} 0x8C of the declaration: {frames:02x?}"));
        }
    }
    let victim_flags: Vec<Vec<u8>> = v.iter().filter(|f| f[0] == 0x8C).cloned().collect();
    if victim_flags != declared || !v.iter().any(|f| event(f) == Some((8, killer_guid, 3))) {
        fails.push(format!("victim frames of the declaration: {v:02x?}"));
    }

    // 1b. For ten seconds after declaring hostility, 0x49 plays sound 0x13
    // before the host looks up the waypoint.
    let sounds = table.killer.sounds.len();
    table.killer.send(&take_waypoint());
    for _ in 0..3 {
        table.exchange();
    }
    if !table.killer.sounds[sounds..].contains(&(killer_guid, 0x13)) {
        fails.push(format!("the 0x49 after the declaration gave sounds {:?}", &table.killer.sounds[sounds..]));
    }
    // Games use record 0 of arena.bin.
    let arena = {
        let mut archives = d2_server::archives::LegacyArchives::open(Path::new(&data), true).unwrap();
        let bin = archives.read(r"data\global\excel\arena.bin").unwrap().expect("installed arena.bin");
        d2_server::egress::frame::ArenaTxt::from_bin(&bin.bytes, 0).expect("arena.bin record 0")
    };
    let scores_before = (last_score(&table.killer.relations, killer_guid).unwrap_or(0), last_score(&table.victim.relations, victim_guid).unwrap_or(0));

    // 2. Out of town the killer attacks the victim until it dies.
    table.walk(FIGHT_WAYPOINT);
    let marks = table.marks();
    table.fight("the player kill");
    // The ear records the victim's class, level and name.
    let ear = (VICTIM.class_id, LEVEL as u8, VICTIM.name.as_bytes().to_vec());
    table.until("the ear", false, |t| t.killer.ears.iter().any(|(_, class, level, name)| (*class, *level, name.clone()) == ear));
    for _ in 0..4 {
        table.exchange();
    }
    // The slain message: type 6, color 4, the killer's class, unit type 0, victim then killer.
    let mut slain = vec![0x5A, 6, 4];
    slain.extend_from_slice(&i32::from(KILLER.class_id).to_le_bytes());
    slain.push(0);
    slain.extend_from_slice(&name_field(VICTIM.name));
    slain.extend_from_slice(&name_field(KILLER.name));
    let [k, v, w] = table.since(marks);
    for (name, frames) in [("killer", &k), ("victim", &v), ("watcher", &w)] {
        if !frames.contains(&slain) {
            fails.push(format!("{name} slain message: {frames:02x?}"));
        }
    }
    if !table.watcher.ears.iter().any(|(_, class, level, name)| (*class, *level, name.clone()) == ear) {
        fails.push(format!("the watcher's ears {:?}: {}", table.watcher.ears, table.watcher.summary()));
    }
    if !table.watcher.corpse_assigns.iter().any(|&(assign, owner, _)| assign && owner == victim_guid) {
        fails.push(format!("the watcher sees no dead body: {:?}", table.watcher.corpse_assigns));
    }
    // Apply any monster kills first. The killer gains the kill bonus plus a
    // percentage of the victim's score. The victim's adjustment uses the killer's
    // updated score. Each client sees its own changed score. The broadcast of
    // others' scores requires a dead-client flag that this scenario does not test.
    let killer_before = last_score(&table.killer.relations[..marks[0]], killer_guid).unwrap_or(scores_before.0);
    let victim_before = last_score(&table.victim.relations[..marks[1]], victim_guid).unwrap_or(scores_before.1);
    let killer_after = killer_before + arena.player_kill + arena.player_kill_percent.wrapping_mul(victim_before) / 100;
    let victim_after = victim_before + arena.player_death + arena.player_death_percent.wrapping_mul(killer_after) / 100;
    let want_k = (killer_after != killer_before).then_some(killer_after);
    let want_v = (victim_after != victim_before).then_some(victim_after);
    if want_k.is_some() && last_score(&k, killer_guid) != want_k {
        fails.push(format!("0x65 of the killer on the killer {:?}, want {want_k:?} ({arena:?}, before {killer_before}/{victim_before})", last_score(&k, killer_guid)));
    }
    if want_v.is_some() && last_score(&v, victim_guid) != want_v {
        fails.push(format!("0x65 of the victim on the victim {:?}, want {want_v:?} ({arena:?})", last_score(&v, victim_guid)));
    }

    // 3. The victim resurrects in town; the killer walks back.
    let samples = table.victim.samples.len();
    table.victim.send(&[0x41]);
    table.until("the resurrection", false, |t| t.victim.samples[samples..].iter().any(|sample| matches!(*sample, Sample::Warp(at) if near_town_start(at))));
    table.walk(0);
    table.until("back in town", false, |t| t.killer.approach(cell(LIVE_TOWN_START), 3));
    for _ in 0..4 {
        table.exchange();
    }

    // 3b. Long after the declaration the hostile delay no longer answers a 0x49.
    let sounds = table.killer.sounds.len();
    table.killer.send(&take_waypoint());
    for _ in 0..3 {
        table.exchange();
    }
    if table.killer.sounds[sounds..].contains(&(killer_guid, 0x13)) {
        fails.push("a 0x49 back in town still met the hostile delay".into());
    }

    // 4. Peace: each clears its own flag (event 4 to the other), then invite and accept make
    // party 3 for both, which the watcher sees.
    let marks = table.marks();
    table.killer.send(&screen(4, 0, victim_guid));
    table.victim.send(&screen(4, 0, killer_guid));
    for _ in 0..3 {
        table.exchange();
    }
    let [k, v, w] = table.since(marks);
    let cleared = [flags(killer_guid, victim_guid, 0), flags(victim_guid, killer_guid, 0)];
    if !cleared.iter().all(|f| w.contains(f)) {
        fails.push(format!("watcher 0x8C of the peace: {w:02x?}"));
    }
    if !v.iter().any(|f| event(f) == Some((0, killer_guid, 4))) || !k.iter().any(|f| event(f) == Some((0, victim_guid, 4))) {
        fails.push(format!("peace events: killer {k:02x?} victim {v:02x?}"));
    }
    let marks = table.marks();
    table.killer.send(&party_command(6, victim_guid));
    for _ in 0..2 {
        table.exchange();
    }
    table.victim.send(&party_command(8, killer_guid));
    for _ in 0..3 {
        table.exchange();
    }
    let [k, v, w] = table.since(marks);
    if !v.iter().any(|f| event(f) == Some((2, killer_guid, 5))) {
        fails.push(format!("victim invite event: {v:02x?}"));
    }
    for (name, frames) in [("killer", &k), ("victim", &v), ("watcher", &w)] {
        if !frames.contains(&party(killer_guid, 3)) || !frames.contains(&party(victim_guid, 3)) {
            fails.push(format!("{name} 0x8D of party 3: {frames:02x?}"));
        }
    }

    fails
}
