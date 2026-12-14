//! Two players take the Jail Level 1 waypoint to observe exploding barrels
//! over TCP. Class 0xb barrels occur here and are absent from the Blood Moor
//! and Cold Plains.
//!
//! Only neutral barrels react. Detonation sends one 0x0E for mode 1, clears
//! targeting and collision, and can damage living units within range 3 in the
//! same room. Neutral barrels within collision distance 2 chain recursively.
//! One frame after the animation, mode 2 takes effect silently. Exploding
//! barrels drop no items.
//!
//! Physical damage uses current life in 1/256 units. With `lo = max(hp >> 5, 1)`
//! and `hi = max(hp >> 3, lo + 1)`, a hit rolls from `lo` up to but excluding
//! `hi + 0x100`, scaled by the object's damage percentage.

use super::*;

const ACTOR: CharacterFixture = CharacterFixture {
    name: "BarrelActor",
    ..PRIMARY_CHARACTER
};
const WATCHER: CharacterFixture = CharacterFixture {
    name: "BarrelWatch",
    ..SECONDARY_CHARACTER
};

const WAYPOINT_NORMAL_BITS: usize = 643;
const ROGUE_ENCAMPMENT: u8 = 0x01;
const JAIL_LEVEL_1: u8 = 0x1d;
const SOUND_WAYPOINT_REFUSED: u16 = 0x13;
/// Around the Rogue Encampment campfire to the town waypoint (as `realm_live_world_maze`).
const TOWN_WAYPOINT_STEPS: [[i32; 2]; 3] = [[4481, 4628], [4496, 4627], [4498, 4617]];

/// Run around the east side of the partition, then follow the north corridor
/// west into the room containing three adjacent neutral barrels.
const BARREL_SEED: u32 = 3;
const JAIL_BARREL_STEPS: [[i32; 2]; 8] = [
    [17782, 5349], [17782, 5338], [17790, 5320], [17778, 5305],
    [17763, 5296], [17755, 5285], [17736, 5281], [17723, 5271],
];
const BARREL_APPROACH: [i32; 2] = [17698, 5271];
const EXPLODING_BARREL: u16 = 0xb;
const CHAIN_DISTANCE: i32 = 2;
const BLAST_RANGE: i32 = 3;
/// Barrels operated in one launch (every Neutral barrel in walk range is tried).
const BARRELS_WANTED: usize = 1;
/// Maximum distance for 0x13 to start a walk. Count the shorter axis plus twice
/// the longer axis after accounting for both half sizes.
const INTERACT_WALK: i32 = 0x32;
/// Half the player width contributes to interaction distance.
const PLAYER_SIZE: i32 = 2;

/// The objects.txt fields of class 0xb the expectations read (objects.bin: stride 0x1c0,
/// `SizeX/Y` 0xd0/0xd4, `FrameCnt` 0xd8, `OperateFn` 0x1b3, `Damage` 0x19c).
#[derive(Clone, Copy, Debug)]
struct BarrelRow {
    size: [i32; 2],
    frame_cnt1: u32,
    operate: u8,
    damage: u8,
}

/// The barrel row, the waypoint ids of the town and the Jail (levels.bin `Waypoint` 0xe4,
/// stride 0x220) and the waypoint classes (objects.bin `OperateFn` 23).
fn barrel_tables(data: &Path) -> (BarrelRow, BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let objects = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let row = &objects[4 + 0x1c0 * usize::from(EXPLODING_BARREL)..][..0x1c0];
    let i32_at = |at: usize| i32::from_le_bytes(row[at..at + 4].try_into().unwrap());
    let barrel = BarrelRow {
        size: [i32_at(0xd0), i32_at(0xd4)],
        frame_cnt1: i32_at(0xd8 + 4) as u32,
        operate: row[0x1b3],
        damage: row[0x19c],
    };
    let count = u32::from_le_bytes(objects[..4].try_into().unwrap()) as usize;
    let wp_classes =
        (0..count).filter(|&class| objects[4 + class * 0x1c0 + 0x1b3] == 23).map(|class| class as u16).collect();
    let levels = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let wp_ids = [ROGUE_ENCAMPMENT, JAIL_LEVEL_1]
        .into_iter()
        .map(|level| {
            let id = levels[4 + usize::from(level) * 0x220 + 0xe4];
            assert_ne!(id, 0xff, "level {level:#x} has no waypoint in levels.bin");
            (level, id)
        })
        .collect();
    (barrel, wp_ids, wp_classes)
}

/// The game seed of this launch (`D2_SERVER_TEST_BARREL_SEED` overrides it).
fn barrel_seed() -> u32 {
    env::var("D2_SERVER_TEST_BARREL_SEED").ok().map_or(BARREL_SEED, |seed| seed.parse().expect("a u32 seed"))
}

fn waypoint_save(character: CharacterFixture, wp_ids: &BTreeMap<u8, u8>, tables: &ItemSaveTables) -> Vec<u8> {
    let mut save = live_save(character, ALPHA_STATS, &[], tables);
    assert_eq!(&save[633..635], b"WS");
    for &id in wp_ids.values() {
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    save
}

/// Operate the nearest waypoint and take 0x49 to `dest` (retrying past the hostile delay's
/// refusal sound 0x13), exchanging both seats; true once the seat's 0x15 and a 0x07 of `dest`
/// arrived.
fn take_waypoint(seat: &mut Seat, other: &mut Seat, wp_classes: &BTreeSet<u16>, dest: u8) -> bool {
    let guid = seat.guid.expect("guid");
    for _ in 0..16 {
        let menus = seat.waypoint_menus.len();
        let mut menu = None;
        for attempt in 0..300u32 {
            if let Some(&wp) = seat.waypoint_menus.get(menus) {
                menu = Some(wp);
                break;
            }
            let pos = seat.position().expect("placed");
            let wp = seat
                .objects
                .iter()
                .filter(|(_, (class, _))| wp_classes.contains(class))
                .min_by_key(|(_, (_, at))| distance(pos, *at))
                .map(|(&guid, &(_, at))| (guid, at));
            if let Some((wp_guid, at)) = wp
                && seat.approach(at, 4)
                && attempt % 10 == 0
            {
                seat.send(&interact_object(wp_guid));
            }
            exchange(&mut [&mut *seat, &mut *other]);
        }
        let Some(wp) = menu else { return false };
        let (reassigns, sounds) = (seat.reassigns.len(), seat.sounds.len());
        let mut take = vec![0x49];
        take.extend_from_slice(&wp.to_le_bytes());
        take.extend_from_slice(&u32::from(dest).to_le_bytes());
        seat.send(&take);
        for _ in 0..300 {
            exchange(&mut [&mut *seat, &mut *other]);
            if seat.sounds[sounds..].contains(&(guid, SOUND_WAYPOINT_REFUSED)) {
                break;
            }
            if seat.reassigns[reassigns..].iter().any(|r| r.0 == guid && r.2 == 1)
                && seat.room_origins.iter().any(|&(area, _)| area == dest)
            {
                return true;
            }
        }
        for _ in 0..30 {
            exchange(&mut [&mut *seat, &mut *other]);
        }
    }
    false
}

/// Collision distance between two stationary objects.
fn collision_distance(a: [i32; 2], a_size: [i32; 2], b: [i32; 2], b_size: [i32; 2]) -> i32 {
    let adjust = -(b_size[0] / 2) - a_size[0] / 2;
    let dx = ((b[0] - a[0]).abs() + adjust).max(0);
    let dy = ((b[1] - a[1]).abs() + adjust).max(0);
    if dx <= dy { (dx + dy * 2) / 2 } else { (dy + dx * 2) / 2 }
}

/// Unit distance beyond the 8 x 8 lookup table.
fn unit_distance(a: [i32; 2], a_size: i32, b: [i32; 2], b_size: i32) -> i32 {
    let half = a_size / 2 + b_size / 2;
    let dx = ((b[0] - a[0]).abs() - half).max(0);
    let dy = ((b[1] - a[1]).abs() - half).max(0);
    if dx > dy { dy + dx * 2 } else { dx + dy * 2 }
}

/// Check range using squared distance.
fn in_blast_range(unit: [i32; 2], barrel: [i32; 2]) -> bool {
    let (dx, dy) = (unit[0] - barrel[0], unit[1] - barrel[1]);
    dx * dx + dy * dy <= BLAST_RANGE * BLAST_RANGE
}

/// Whether two subtiles are certainly in one room: the 0x07 packets carry room origins only
/// (no sizes), and a room boundary between two points lies on the origin line of the room that
/// holds one of them, so no origin line between them on either axis means one room.
fn certainly_one_room(seat: &Seat, a: [i32; 2], b: [i32; 2]) -> bool {
    !seat.room_origins.iter().any(|&(_, origin)| {
        let (ox, oy) = (i32::from(origin[0]) * 5, i32::from(origin[1]) * 5);
        (a[0].min(b[0]) < ox && ox <= a[0].max(b[0])) || (a[1].min(b[1]) < oy && oy <= a[1].max(b[1]))
    })
}

/// Compute the chain of neutral barrels within collision distance 2 of each
/// detonation. Requiring a shared room gives the lower bound. Ignoring room
/// boundaries gives the upper bound.
fn expected_chain(seat: &Seat, start: u32, size: [i32; 2]) -> (BTreeSet<u32>, BTreeSet<u32>) {
    let neutral: BTreeMap<u32, [i32; 2]> = seat
        .objects
        .iter()
        .filter(|(guid, (class, _))| *class == EXPLODING_BARREL && seat.object_modes.get(guid) == Some(&0))
        .map(|(&guid, &(_, at))| (guid, at))
        .collect();
    let closure = |same_room: &dyn Fn([i32; 2], [i32; 2]) -> bool| {
        let mut done = BTreeSet::from([start]);
        let mut todo = vec![start];
        while let Some(guid) = todo.pop() {
            let at = neutral[&guid];
            for (&other, &other_at) in &neutral {
                if !done.contains(&other)
                    && collision_distance(at, size, other_at, size) <= CHAIN_DISTANCE
                    && same_room(at, other_at)
                {
                    done.insert(other);
                    todo.push(other);
                }
            }
        }
        done
    };
    (closure(&|a, b| certainly_one_room(seat, a, b)), closure(&|_, _| true))
}

/// Maximum damage from one hit when life is below `(life + 1) << 8` in 1/256 units.
fn max_counter_attack_damage(life: u32, damage_pct: u8) -> u32 {
    let hp = (life + 1) << 8;
    let lo = (hp >> 5).max(1);
    let hi = (hp >> 3).max(lo + 1);
    u32::from(damage_pct) * (hi + 0xff) / 100
}

#[derive(Debug)]
struct Detonation {
    barrel: u32,
    chain: BTreeSet<u32>,
    actor_at: [i32; 2],
    life_before: Option<u32>,
    /// The actor's exchange that carried the barrel's 0x0E.
    exchange: u32,
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_detonates_an_exploding_barrel_beside_an_observer() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (row, wp_ids, wp_classes) = barrel_tables(data_path);
    assert_eq!(row.operate, 7, "objects.txt row 0xb: OperateFn 7 (ObjectDetonateExplosiveBarrel)");
    assert!(row.damage > 0, "objects.txt row 0xb Damage");
    let dir = tempfile::tempdir().unwrap();
    let actor_path = dir.path().join("BarrelActor.d2s");
    let watcher_path = dir.path().join("BarrelWatch.d2s");
    fs::write(&actor_path, waypoint_save(ACTOR, &wp_ids, &tables)).unwrap();
    fs::write(&watcher_path, waypoint_save(WATCHER, &wp_ids, &tables)).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&actor_path)
        .arg("--peer-save")
        .arg(&watcher_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(barrel_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);

    let mut actor = Seat::new(ACTOR.name, ready_saved_character(address, false, false, ACTOR));
    actor.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    let mut watcher = Seat::new(WATCHER.name, ready_saved_character(address, false, false, WATCHER));
    watcher.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut actor.wire);
    send_join_act(&mut watcher.wire);
    until_ready(&mut [&mut actor, &mut watcher]);
    actor.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    watcher.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    for _ in 0..8 {
        exchange(&mut [&mut actor, &mut watcher]);
    }
    let actor_guid = actor.guid.expect("actor 0x59");

    // Both seats to the town waypoint, then into Jail Level 1.
    for step in TOWN_WAYPOINT_STEPS {
        actor.order = None;
        watcher.order = None;
        for _ in 0..300 {
            let a = actor.approach(step, 2);
            let w = watcher.approach(step, 3);
            if a && w {
                break;
            }
            exchange(&mut [&mut actor, &mut watcher]);
        }
    }
    assert!(take_waypoint(&mut actor, &mut watcher, &wp_classes, JAIL_LEVEL_1), "actor 0x49 to the Jail: {}", actor.summary());
    assert!(
        take_waypoint(&mut watcher, &mut actor, &wp_classes, JAIL_LEVEL_1),
        "watcher 0x49 to the Jail: {}",
        watcher.summary()
    );
    for _ in 0..12 {
        exchange(&mut [&mut actor, &mut watcher]);
    }
    actor.order = None;
    watcher.order = None;

    let mut fails = Vec::new();
    let mut detonations: Vec<Detonation> = Vec::new();
    // Barrels in Operating (operated or chained) and barrels the server walk did not reach.
    let mut spent: BTreeSet<u32> = BTreeSet::new();
    let mut unreachable: BTreeMap<u32, Option<[i32; 2]>> = BTreeMap::new();

    // Both clients must hold the barrel room when its objects change mode.
    // Leave the observer in the corridor while the actor approaches the chain.
    for step in JAIL_BARREL_STEPS {
        actor.order = None;
        watcher.order = None;
        for _ in 0..300 {
            let a = actor.approach(step, 2);
            let w = watcher.approach(step, 3);
            if a && w {
                break;
            }
            exchange(&mut [&mut actor, &mut watcher]);
        }
        eprintln!("Jail step {step:?} actor {:?} observer {:?}", actor.position(), watcher.position());
    }
    actor.order = None;
    for _ in 0..300 {
        if actor.approach(BARREL_APPROACH, 2) {
            break;
        }
        exchange(&mut [&mut actor, &mut watcher]);
    }

    // Prefer a neutral barrel with a neutral partner in chain distance.
    loop {
        let here = actor.position().expect("placed");
        let Some((guid, _)) = actor
            .objects
            .iter()
            .filter(|(guid, (class, at))| {
                *class == EXPLODING_BARREL
                    && actor.object_modes.get(guid) == Some(&0)
                    && !spent.contains(guid)
                    && !unreachable.contains_key(guid)
                    && watcher.objects.contains_key(guid)
                    && unit_distance(here, PLAYER_SIZE, *at, row.size[0]) <= INTERACT_WALK
            })
            .min_by_key(|(guid, (_, at))| {
                let paired = expected_chain(&actor, **guid, row.size).1.len() > 1;
                (!paired, unit_distance(here, PLAYER_SIZE, *at, row.size[0]), **guid)
            })
            .map(|(&guid, &(_, at))| (guid, at))
        else {
            break;
        };
        // The server walks to the barrel before operating it. Compute the expected
        // chain from the actor's view while the barrel is still neutral.
        let (certain, possible) = expected_chain(&actor, guid, row.size);
        let (a_from, w_from) = (actor.object_state_frames.len(), watcher.object_state_frames.len());
        for step in 0..240u32 {
            if step == 0 || (step % 10 == 0 && actor.idle >= 3) {
                actor.send(&interact_object(guid));
            }
            exchange(&mut [&mut actor, &mut watcher]);
            if actor.object_state_frames[a_from..].iter().any(|&(g, _, _)| g == guid) {
                break;
            }
        }
        let Some(&(_, _, operated_at)) = actor.object_state_frames[a_from..].iter().find(|&&(g, _, _)| g == guid)
        else {
            unreachable.insert(guid, actor.position());
            continue;
        };
        let actor_at = actor.position().expect("placed");
        let life_before = actor.lives.iter().filter(|&&(_, at)| at < operated_at).map(|&(life, _)| life).last();
        // Allow time for the silent transition to mode 2 before checking for another 0x0E.
        for _ in 0..(row.frame_cnt1 >> 8) + 8 {
            exchange(&mut [&mut actor, &mut watcher]);
        }
        let chain = check_detonation(&actor, &watcher, a_from, w_from, guid, &certain, &possible, &mut fails);
        spent.extend(possible.iter().copied());
        spent.extend(chain.iter().copied());
        detonations.push(Detonation { barrel: guid, chain, actor_at, life_before, exchange: operated_at });

        // A barrel outside mode 0 ignores another interaction.
        let (again, w_again) = (actor.object_state_frames.len(), watcher.object_state_frames.len());
        actor.send(&interact_object(guid));
        for _ in 0..6 {
            exchange(&mut [&mut actor, &mut watcher]);
        }
        if actor.object_state_frames[again..].iter().any(|&(g, _, _)| g == guid)
            || watcher.object_state_frames[w_again..].iter().any(|&(g, _, _)| g == guid)
        {
            fails.push(format!("barrel {guid}: a second operate out of mode 0 sent a 0x0E"));
        }
    }

    // Damage: each detonated barrel within range 3 of the actor rolls one counter-attack on it,
    // applied in the frame of the operate.
    let mut hits_possible = 0usize;
    let mut observed = 0usize;
    for detonation in &detonations {
        let in_range = detonation
            .chain
            .iter()
            .filter(|guid| actor.objects.get(guid).is_some_and(|&(_, at)| in_blast_range(detonation.actor_at, at)))
            .count();
        hits_possible += in_range;
        let window = |at: u32| at + 1 >= detonation.exchange && at <= detonation.exchange + 1;
        // Monster hits share the window, so the 0x0D only count as an observation.
        let hits = actor.player_hits.iter().filter(|hit| hit.0 == actor_guid && window(hit.3)).count();
        let after = actor.lives.iter().filter(|&&(_, at)| window(at)).map(|&(life, _)| life).last();
        if let (Some(before), Some(after)) = (detonation.life_before, after) {
            let drop = before.saturating_sub(after);
            if drop > 0 || hits > 0 {
                observed += 1;
            }
            let bound = in_range as u32 * max_counter_attack_damage(before, row.damage);
            if drop * 256 > bound + 255 {
                fails.push(format!(
                    "barrel {}: life {before} -> {after} exceeds {in_range} counter-attacks of objects.txt Damage {} (bound {bound}/256)",
                    detonation.barrel, row.damage
                ));
            }
        } else if hits > 0 {
            observed += 1;
        }
    }
    if barrel_seed() == BARREL_SEED && !detonations.iter().any(|d| d.chain.len() == 3) {
        fails.push(format!("expected a three-barrel chain visible to both players, got {detonations:?}"));
    }
    if detonations.len() < BARRELS_WANTED {
        fails.push(format!(
            "only {} exploding barrels operated (pos={:?}, unreachable={unreachable:?}, {} Jail rooms, barrels={:?})",
            detonations.len(),
            actor.position(),
            actor.room_origins.iter().filter(|r| r.0 == JAIL_LEVEL_1).count(),
            actor
                .objects
                .iter()
                .filter(|(_, (class, _))| *class == EXPLODING_BARREL)
                .map(|(g, (_, at))| (*g, *at, actor.object_modes.get(g).copied()))
                .collect::<Vec<_>>()
        ));
    }
    let known: Vec<(u32, [i32; 2])> = actor
        .objects
        .iter()
        .filter(|(_, (class, _))| *class == EXPLODING_BARREL)
        .map(|(&g, &(_, at))| (g, at))
        .collect();
    let pairs: Vec<(u32, u32)> = known
        .iter()
        .flat_map(|a| known.iter().map(move |b| (a, b)))
        .filter(|(a, b)| a.0 < b.0 && collision_distance(a.1, row.size, b.1, row.size) <= CHAIN_DISTANCE)
        .map(|(a, b)| (a.0, b.0))
        .collect();
    eprintln!("barrel seed {}: barrels {known:?}, pairs in chain distance {pairs:?}", barrel_seed());
    eprintln!(
        "barrel objects: {:?}",
        actor.objects.iter().filter(|(_, (_, at))| !in_town(*at)).map(|(g, (c, at))| (*g, *c, *at)).collect::<Vec<_>>()
    );
    eprintln!(
        "barrel: detonations {detonations:?}, counter-attacks in range {hits_possible}, observed damage {observed}, row {row:?}, actor lives {:?}, actor 0x0D {:?}",
        actor.lives, actor.player_hits
    );

    leave(&mut watcher);
    leave(&mut actor);
    stop(server, "barrel live world");
    assert!(fails.is_empty(), "barrel TCP failures:\n{}", fails.join("\n"));
}

/// The 0x0E of one operate on both seats: mode 1 once for the operated barrel and for a chain
/// between `certain` and `possible`, the same chain on both seats, all in one exchange, and no
/// other mode for them afterwards. Returns the actor's chain.
#[allow(clippy::too_many_arguments)]
fn check_detonation(
    actor: &Seat,
    watcher: &Seat,
    a_from: usize,
    w_from: usize,
    barrel: u32,
    certain: &BTreeSet<u32>,
    possible: &BTreeSet<u32>,
    fails: &mut Vec<String>,
) -> BTreeSet<u32> {
    let mut chains = Vec::new();
    for (seat, from) in [(actor, a_from), (watcher, w_from)] {
        let frames: Vec<(u32, u32, u32)> = seat.object_state_frames[from..].to_vec();
        let ones: BTreeSet<u32> = frames
            .iter()
            .filter(|&&(guid, mode, _)| mode == 1 && seat.objects.get(&guid).is_some_and(|&(c, _)| c == EXPLODING_BARREL))
            .map(|&(guid, _, _)| guid)
            .collect();
        if !ones.is_superset(certain) || !ones.is_subset(possible) {
            fails.push(format!(
                "{}: barrel {barrel} chain 0x0E mode 1 {ones:?}, expected between {certain:?} and {possible:?} ({frames:?})",
                seat.name
            ));
        }
        let exchanges: BTreeSet<u32> =
            frames.iter().filter(|&&(guid, _, _)| ones.contains(&guid)).map(|&(_, _, at)| at).collect();
        if exchanges.len() != 1 {
            fails.push(format!("{}: barrel {barrel} chain 0x0E spread over exchanges {exchanges:?}", seat.name));
        }
        for &guid in &ones {
            let modes: Vec<u32> = frames.iter().filter(|&&(g, _, _)| g == guid).map(|&(_, mode, _)| mode).collect();
            if modes != [1] {
                fails.push(format!(
                    "{}: barrel {guid} 0x0E modes {modes:?}, expected [1] (ObjectModeOpenObject sends none)",
                    seat.name
                ));
            }
        }
        chains.push(ones);
    }
    if chains[0] != chains[1] {
        fails.push(format!("barrel {barrel}: actor chain {:?} != watcher chain {:?}", chains[0], chains[1]));
    }
    chains.swap_remove(0)
}
