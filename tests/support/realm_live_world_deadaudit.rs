//! Run orders (0x03) during and after a melee attack. The target's life drop
//! marks the damage frame. A run one frame later should interrupt the attack,
//! clear the animation timers and start movement visible to the target.
//!
//! The interruption window extends through five frames after animation end.
//! The attack has already returned to idle by then, so the boundary itself
//! requires a unit test. The second run checks movement well after the attack.

use super::*;

const MOVER: CharacterFixture = CharacterFixture {
    name: "DeadAuditMover",
    ..PRIMARY_CHARACTER
};
const TARGET: CharacterFixture = CharacterFixture {
    name: "DeadAuditTarget",
    ..SECONDARY_CHARACTER
};
const LEVEL: u32 = 20;
/// Strength 60, dexterity 100: unarmed hits that do not kill the 400-point target quickly.
const MOVER_STATS: &[(u32, u32)] = &[
    (0, 60),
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
const TARGET_STATS: &[(u32, u32)] = &[
    (0, 25),
    (1, 15),
    (2, 20),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, LEVEL),
];
const UNIT_PLAYER: u32 = 0;
const BUDGET: u32 = 1500;
/// Frames the run gets to start: the target must see the mover's 0x0F within them.
const MOVE_FRAMES: u32 = 8;
/// Frames the mover waits for an own-position report that shows the run. The host reports the
/// position only on its vitals cadence, a forced update every 10 to 20 frames that may still
/// skip an unchanged stamina, so the first report can come well after [`MOVE_FRAMES`].
const REPORT_FRAMES: u32 = 100;
const FIGHT_WAYPOINT: usize = LIVE_ROUTE_MOOR_FROM + 3;
/// A size-2 player occupies a cross with bit 0x1000 at the center. The mover's
/// cross checks mask 0x1c09, so a straight approach stops two cells away and
/// a diagonal approach can get within one cell. Both gaps count as melee
/// contact because the distance table gives at most zero for these offsets.
const MELEE_REACH: i32 = 2;

fn leveled_save(character: CharacterFixture, stats: &[(u32, u32)], tables: &ItemSaveTables) -> Vec<u8> {
    let mut bytes = live_save(character, stats, &[], tables);
    bytes[0x2b] = LEVEL as u8;
    finalize_character_save(&mut bytes);
    bytes
}

/// Party action, state and target GUID (0x5D).
fn screen(action: u8, state: u8, guid: u32) -> Vec<u8> {
    let mut packet = vec![0x5D, action, state];
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

struct Pair<'a> {
    mover: &'a mut Seat,
    target: &'a mut Seat,
}

impl Pair<'_> {
    fn exchange(&mut self) {
        exchange(&mut [&mut *self.mover, &mut *self.target]);
    }

    fn until(&mut self, what: &str, follow: bool, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..BUDGET {
            if done(self) {
                return;
            }
            if follow && let Some(at) = self.mover.position() {
                self.target.approach(at, 2);
            }
            self.exchange();
        }
        panic!("{what}:\n{}\n{}", self.mover.summary(), self.target.summary());
    }

    fn walk(&mut self, to: usize) {
        let here = self.mover.position().expect("placed");
        let from = (0..LIVE_ROUTE.len()).min_by_key(|&i| distance(cell(LIVE_ROUTE[i]), here)).unwrap();
        let points: Vec<usize> = if from <= to { (from..=to).collect() } else { (to..=from).rev().collect() };
        for index in points {
            let point = cell(LIVE_ROUTE[index]);
            self.until(&format!("route point {index} {point:?}"), true, |pair| pair.mover.approach(point, 2));
        }
    }

    /// The target's own life (whole points) as last reported.
    fn target_life(&self) -> Option<u32> {
        self.target.lives.last().map(|&(life, _)| life)
    }

    /// Sends a 0x03 to a free point `RUN` subtiles away from the target. Reports whether the
    /// target saw the mover's 0x0F within [`MOVE_FRAMES`] frames, and how far the mover's own
    /// position reports got from the start by the first one that shows the run (at most
    /// [`REPORT_FRAMES`] frames later).
    fn run_away(&mut self) -> (i32, bool) {
        const RUN: i32 = 6;
        let from = self.mover.position().expect("placed");
        let other = self.target.position().unwrap_or(from);
        let step = |a: i32, b: i32| if a >= b { RUN } else { -RUN };
        let to = [from[0] + step(from[0], other[0]), from[1] + step(from[1], other[1])];
        self.target.others_moved.clear();
        let reports = self.mover.samples.len();
        self.mover.run_to(to);
        for _ in 0..MOVE_FRAMES {
            self.exchange();
        }
        let mover_guid = self.mover.guid.expect("the own 0x59");
        let seen = self.target.others_moved.contains(&mover_guid);
        let moved = |mover: &Seat| {
            mover.samples[reports..]
                .iter()
                .map(|&(Sample::At(at) | Sample::Warp(at))| distance(at, from))
                .max()
                .unwrap_or(0)
        };
        for _ in 0..REPORT_FRAMES {
            if moved(self.mover) >= 2 {
                break;
            }
            self.exchange();
        }
        (moved(self.mover), seen)
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_live_world_run_order_interrupts_an_attack_animation() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u32 ^ std::process::id();
    let gsid = (nonce & 0x3fff_ffff) + 0x4000_0000;
    let mut sequence = (nonce.rotate_left(7) & 0xffff_ff00).max(256);
    let game_id = 58_000 + ((nonce >> 8) % 3_000) as u16;
    let seated = [(MOVER, MOVER_STATS, format!("dam{nonce:08x}")), (TARGET, TARGET_STATS, format!("dat{nonce:08x}"))];
    for (character, stats, account) in &seated {
        let key = format!("realmd:char:{account}:{}", character.name);
        let version = format!("realmd:charver:{account}/{}", character.name);
        redis.seed(&key, &leveled_save(*character, stats, &tables));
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
        .args(["--game-count", "1", "--seats", "2", "--write-saves", "--live-world", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    await_realm("deadaudit game server registration", || redis.get(&format!("realmd:gs:{gsid:x}")));
    let mut create = vec![0, 1, 0, 0];
    create.extend_from_slice(format!("Dea{nonce:08x}").as_bytes());
    create.extend_from_slice(b"\0\0\0");
    let reply = redis.request(&queue, 0x20, sequence, &create);
    assert_realm_reply(&reply, 0x20, sequence, 0, game_id);
    sequence += 1;
    let mut seats = Vec::new();
    for (character, _, account) in &seated {
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, sequence, &join);
        assert_realm_reply(&reply, 0x21, sequence, 0, game_id);
        sequence += 1;
        let mut seat = Seat::new(character.name, ready_realm_character(address, game_id, *character));
        send_join_act(&mut seat.wire);
        seats.push(seat);
        let mut all: Vec<&mut Seat> = seats.iter_mut().collect();
        until_ready(&mut all);
    }
    let [mut mover, mut target]: [Seat; 2] = seats.try_into().ok().expect("two seats");
    let mut pair = Pair { mover: &mut mover, target: &mut target };
    for _ in 0..3 {
        pair.exchange();
    }
    let target_guid = pair.target.guid.expect("the own 0x59");
    let mut fails: Vec<String> = Vec::new();

    // The mover declares hostility in town. Both players are level 20.
    pair.mover.send(&screen(4, 1, target_guid));
    for _ in 0..4 {
        pair.exchange();
    }
    pair.walk(FIGHT_WAYPOINT);

    // 1. Inside the animation: attack until the target's life drops (Attack1 at its damage
    // frame), then a 0x03 the next frame.
    let mut last_order = 0;
    pair.until("an attack that lands", false, |p| {
        let Some(at) = p.target.position() else { return false };
        let life = p.target_life();
        if p.mover.approach(at, MELEE_REACH) && p.mover.exchanges >= last_order + 24 {
            p.mover.attack(UNIT_PLAYER, target_guid);
            last_order = p.mover.exchanges;
            // Wait for this swing: the damage frame comes within the animation.
            for _ in 0..20 {
                p.exchange();
                if p.target_life() < life {
                    return true;
                }
            }
        }
        false
    });
    let (moved, seen) = pair.run_away();
    if moved < 2 || !seen {
        fails.push(format!(
            "0x03 inside the attack animation: moved {moved} subtiles, target saw the move within {MOVE_FRAMES} frames {seen}\n{}",
            pair.mover.summary()
        ));
    }

    // 2. Long after the attack (Neutral): the same order moves.
    for _ in 0..40 {
        pair.exchange();
    }
    let (moved, seen) = pair.run_away();
    if moved < 2 || !seen {
        fails.push(format!("0x03 after the attack: moved {moved} subtiles, target saw the move within {MOVE_FRAMES} frames {seen}\n{}", pair.mover.summary()));
    }

    leave(&mut target);
    leave(&mut mover);
    stop(server, "deadaudit");
    assert!(fails.is_empty(), "{} failures:\n{}", fails.len(), fails.join("\n"));
}
