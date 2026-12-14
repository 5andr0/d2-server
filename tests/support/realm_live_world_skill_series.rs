//! Compare six characters' skill casts using the same saves, seed and scripts.
//! The Dark Wood waypoint gives the scenarios a common starting pack.
//!
//! - The Sorceress casts Fire Bolt and Ice Bolt with their masteries.
//! - The Necromancer uses Teeth, Revive and Corpse Explosion and tests refusal
//!   on a unique corpse. Wait for death mode 9 before targeting a corpse.
//! - The Paladin casts Blessed Hammer beside a monster.
//! - The Barbarian uses Leap Attack, Whirlwind and Leap.
//! - The Druid casts Firestorm, Twister, Arctic Blast, Volcano and Armageddon.
//! - The Assassin casts Blade Sentinel and channels Blade Fury.
//!
//! A skill selection or cast starts a segment. Hold requests (0x0F) stay in
//! that segment. Count Pongs to place effects relative to each cast and number
//! units by first appearance so differing GUIDs do not obscure the comparison.
//! Keep the raw messages and time-stamped 0x95 vitals for movement checks.
//!
//! Use `D2_SERVER_EXPECTED_SERIES` and `D2_SERVER_SERIES_OUT` as in the shared
//! harness. `D2_SERVER_SKILL_SERIES_ONLY` selects a comma-separated subset.

use super::*;
use std::cell::RefCell;

/// Levels.txt: the Dark Wood (its waypoint is the harness' `dark-wood` arena).
const ARENA: u8 = DARK_WOOD;

/// skills.txt ids.
const FIRE_BOLT: u16 = 36;
const ICE_BOLT: u16 = 39;
const FIRE_MASTERY: u16 = 61;
const COLD_MASTERY: u16 = 65;
const TEETH: u16 = 67;
const CORPSE_EXPLOSION: u16 = 74;
const REVIVE: u16 = 95;
const BLESSED_HAMMER: u16 = 112;
const LEAP: u16 = 132;
const LEAP_ATTACK: u16 = 143;
const WHIRLWIND: u16 = 151;
const FIRESTORM: u16 = 225;
const ARCTIC_BLAST: u16 = 230;
const TWISTER: u16 = 240;
const VOLCANO: u16 = 244;
const ARMAGEDDON: u16 = 249;
const BLADE_SENTINEL: u16 = 257;
const BLADE_FURY: u16 = 266;

/// The first skill id of each class's 30 save slots (charstats / skills.txt order).
const SORC_BASE: u16 = 36;
const NEC_BASE: u16 = 66;
const PAL_BASE: u16 = 96;
const BARB_BASE: u16 = 126;
const DRUID_BASE: u16 = 221;
const ASSN_BASE: u16 = 251;

const fn slot(skill: u16, base: u16) -> usize {
    (skill - base) as usize
}

const SORC: CharacterFixture = CharacterFixture {
    name: "CapSorc",
    class_id: 1,
    strength: None,
    ranks: &[
        (slot(FIRE_BOLT, SORC_BASE), 5),
        (slot(ICE_BOLT, SORC_BASE), 5),
        (slot(FIRE_MASTERY, SORC_BASE), 10),
        (slot(COLD_MASTERY, SORC_BASE), 10),
    ],
};
const NEC: CharacterFixture = CharacterFixture {
    name: "CapNec",
    class_id: 2,
    strength: None,
    ranks: &[(slot(TEETH, NEC_BASE), 20), (slot(CORPSE_EXPLOSION, NEC_BASE), 5), (slot(REVIVE, NEC_BASE), 5)],
};
const PAL: CharacterFixture = CharacterFixture {
    name: "CapPal",
    class_id: 3,
    strength: None,
    ranks: &[(slot(BLESSED_HAMMER, PAL_BASE), 10)],
};
const BARB: CharacterFixture = CharacterFixture {
    name: "CapBarb",
    class_id: 4,
    strength: None,
    ranks: &[(slot(LEAP, BARB_BASE), 5), (slot(LEAP_ATTACK, BARB_BASE), 5), (slot(WHIRLWIND, BARB_BASE), 10)],
};
const DRUID: CharacterFixture = CharacterFixture {
    name: "CapDruid",
    class_id: 5,
    strength: None,
    ranks: &[
        (slot(FIRESTORM, DRUID_BASE), 5),
        (slot(ARCTIC_BLAST, DRUID_BASE), 5),
        (slot(TWISTER, DRUID_BASE), 5),
        (slot(VOLCANO, DRUID_BASE), 5),
        (slot(ARMAGEDDON, DRUID_BASE), 5),
    ],
};
const ASSN: CharacterFixture = CharacterFixture {
    name: "CapAssn",
    class_id: 6,
    strength: None,
    ranks: &[(slot(BLADE_SENTINEL, ASSN_BASE), 5), (slot(BLADE_FURY, ASSN_BASE), 5)],
};

/// Base stats, life 400, mana 500 (enough for every cast of a scenario), stamina, level 1.
const HERO_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 25),
    (2, 25),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 500 << 8),
    (9, 500 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, 1),
];

/// Exchanges a cast is given before the next one (a cast animation plus its missile's flight).
const SETTLE: u32 = 20;
/// The longest approach to a monster.
const ENGAGE_BUDGET: u32 = 300;

/// Client messages that start a cast segment: select skill and the skill-on-location /
/// skill-on-unit commands (0x0F holds stay inside the segment of their 0x0C).
const CAST_OPS: [u8; 5] = [0x3c, 0x05, 0x06, 0x0c, 0x0d];
/// Server messages of a skill's effect seen by its caster: unit hit (0x0C), reassign (0x15),
/// unit casts (0x4C / 0x4D), monster mode and path updates (0x67-0x6D), unit removal (0x0A),
/// corpse assign (0x8E), monster adds (0xAC, a revived corpse), pet updates (0x7A), the
/// progressive skill event (0xA3), the force-stop skill (0xA5) and the state messages
/// (0xA7-0xAA).
const EFFECT_OPS: [u8; 19] = [
    0x0a, 0x0c, 0x15, 0x4c, 0x4d, 0x67, 0x68, 0x69, 0x6a, 0x6b, 0x6c, 0x6d, 0x7a, 0x8e, 0xa3, 0xa5, 0xa7, 0xa8, 0xa9,
];

thread_local! {
    /// The 0xAC of every monster seen through [`xchg`]: the unique flags are read from it.
    static ASSIGNS: RefCell<BTreeMap<u32, Vec<u8>>> = const { RefCell::new(BTreeMap::new()) };
    /// Revive and Corpse Explosion accept corpses after 0x69 reaches mode 9.
    /// Mode 8 is still the death animation.
    static CORPSES: RefCell<BTreeSet<u32>> = const { RefCell::new(BTreeSet::new()) };
}

/// One exchange like [`exchange_one`], keeping each monster's 0xAC.
fn xchg(seat: &mut Seat) {
    seat.ping_sent = Instant::now();
    seat.send(&ADMISSION_PING);
    let before = seat.position();
    loop {
        let frame = next_frame(&mut seat.wire).unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
        if frame[0] == 0xac && frame.len() >= 13 {
            let guid = u32::from_le_bytes(frame[1..5].try_into().unwrap());
            ASSIGNS.with(|assigns| {
                assigns.borrow_mut().entry(guid).or_insert_with(|| frame.clone());
            });
        }
        if frame[0] == 0x69 && frame.len() >= 6 && frame[5] == 9 {
            let guid = u32::from_le_bytes(frame[1..5].try_into().unwrap());
            CORPSES.with(|corpses| corpses.borrow_mut().insert(guid));
        }
        if seat.handle(&frame) {
            break;
        }
    }
    seat.exchanges += 1;
    if seat.position() == before {
        seat.idle += 1;
    }
    if let Some(position) = seat.position()
        && seat.trail.last().is_none_or(|&last| distance(last, position) >= 3)
    {
        seat.trail.push(position);
    }
}

fn settle(seat: &mut Seat, frames: u32) {
    for _ in 0..frames {
        xchg(seat);
    }
}

fn until_tapped(seat: &mut Seat, budget: u32, mut done: impl FnMut(&mut Seat) -> bool) -> bool {
    for _ in 0..budget {
        if done(seat) {
            return true;
        }
        xchg(seat);
    }
    done(seat)
}

/// Unique or superunique status from the monster's 0xAC flags.
fn unique_kind(guid: u32) -> Option<&'static str> {
    let frame = ASSIGNS.with(|assigns| assigns.borrow().get(&guid).cloned())?;
    let Ok(Some((MonsterPacket::Assign(assign), _))) = monsters::decode(&frame) else { return None };
    let unique = assign.decode_bits(None).unique?;
    Some(if unique.superunique {
        "superunique"
    } else if unique.champion {
        "champion"
    } else if unique.unique {
        "unique"
    } else if unique.minion {
        "minion"
    } else {
        return None;
    })
}

/// Join, the town waypoint and the waypoint to the arena; false (with a STOP step) when a
/// leg was not reached.
fn to_arena(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) -> bool {
    ASSIGNS.with(|assigns| assigns.borrow_mut().clear());
    CORPSES.with(|corpses| corpses.borrow_mut().clear());
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}", seat.position()));
    for _ in 0..10 {
        exchange_one(seat);
    }
    let Some(waypoint) = open_town_waypoint(seat, data, steps) else { return false };
    let mut take = vec![0x49];
    take.extend_from_slice(&waypoint.to_le_bytes());
    take.extend_from_slice(&u32::from(ARENA).to_le_bytes());
    let warps_before = warps(seat);
    seat.send(&take);
    if !until_tapped(seat, SERIES_BUDGET, |seat| warps(seat) > warps_before && seat.areas.contains(&ARENA)) {
        steps.push(format!("STOP: the waypoint did not take the hero: {}", seat.summary()));
        return false;
    }
    settle(seat, 20);
    let pack: Vec<String> = seat
        .monsters
        .iter()
        .filter(|(_, m)| m.alive)
        .map(|(g, m)| format!("{g}:{:#x}@{:?}{}", m.class, m.at, unique_kind(*g).map_or(String::new(), |k| format!(" {k}"))))
        .collect();
    steps.push(format!("arena at {:?}: {} monsters {pack:?}", seat.position(), pack.len()));
    true
}

/// The cell `short` cells before `to` on the line from `from` (Chebyshev steps).
fn short_of(from: [i32; 2], to: [i32; 2], short: i32) -> [i32; 2] {
    let (dx, dy) = (from[0] - to[0], from[1] - to[1]);
    let span = dx.abs().max(dy.abs());
    if span <= short {
        return from;
    }
    [to[0] + dx * short / span, to[1] + dy * short / span]
}

/// The nearest living monster (lowest GUID on ties), approached until within `reach`.
///
/// Aim `reach - 1` cells short of the monster. A long path can stall despite
/// repeated orders. After eight exchanges without movement, step three cells
/// in a rotating direction and resume the approach.
fn engage(seat: &mut Seat, reach: i32, skip: &BTreeSet<u32>, steps: &mut Vec<String>) -> Option<(u32, Monster)> {
    const HOPS: [[i32; 2]; 6] = [[0, -3], [3, 0], [3, -3], [-3, 0], [0, 3], [-3, -3]];
    let mut target = None;
    let (mut last, mut stalled, mut hops) = (None::<[i32; 2]>, 0u32, 0usize);
    let mut detour = None::<[i32; 2]>;
    let reached = until_tapped(seat, ENGAGE_BUDGET, |seat| {
        target = seat.nearest_monster(skip);
        let Some((_, monster)) = target else { return false };
        let Some(position) = seat.position() else { return false };
        if distance(position, monster.at) <= reach {
            return true;
        }
        if last == Some(position) {
            stalled += 1;
        } else {
            (last, stalled) = (Some(position), 0);
        }
        if detour.is_some_and(|hop| distance(position, hop) <= 1 || stalled >= 8) {
            (detour, stalled) = (None, 0);
            seat.order = None;
        } else if detour.is_none() && stalled >= 8 {
            let [hx, hy] = HOPS[hops % HOPS.len()];
            hops += 1;
            (detour, stalled) = (Some([position[0] + hx, position[1] + hy]), 0);
            seat.order = None;
        }
        match detour {
            Some(hop) => {
                seat.approach(hop, 1);
            }
            None => {
                seat.approach(short_of(position, monster.at, (reach - 1).max(1)), 1);
            }
        }
        false
    });
    match target.filter(|_| reached) {
        Some((guid, monster)) => {
            seat.order = None;
            steps.push(format!("engage {guid} class {:#x} at {:?} from {:?}", monster.class, monster.at, seat.position()));
            Some((guid, monster))
        }
        None => {
            steps.push(format!("STOP: no monster within {reach}: {}", seat.summary()));
            None
        }
    }
}

fn select_right(seat: &mut Seat, skill: u16) {
    let mut packet = vec![0x3c];
    packet.extend_from_slice(&skill.to_le_bytes());
    packet.extend_from_slice(&[0, 0, 0xff, 0xff, 0xff, 0xff]);
    seat.send(&packet);
    xchg(seat);
}

fn at_packet(op: u8, at: [i32; 2]) -> Vec<u8> {
    let mut packet = vec![op];
    packet.extend_from_slice(&(at[0] as u16).to_le_bytes());
    packet.extend_from_slice(&(at[1] as u16).to_le_bytes());
    packet
}

/// 0x0C: the right skill at a location.
fn cast_at(seat: &mut Seat, at: [i32; 2]) {
    seat.send(&at_packet(0x0c, at));
}

/// 0x0C, then a 0x0F hold every exchange for `holds` exchanges (a channelled skill).
fn channel_at(seat: &mut Seat, at: [i32; 2], holds: u32) {
    cast_at(seat, at);
    for _ in 0..holds {
        xchg(seat);
        seat.send(&at_packet(0x0f, at));
    }
}

/// 0x0D: the right skill on a unit.
fn cast_on(seat: &mut Seat, unit_type: u32, guid: u32) {
    let mut packet = vec![0x0d];
    packet.extend_from_slice(&unit_type.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    seat.send(&packet);
}

/// The current cell of a tracked monster.
fn monster_at(seat: &Seat, guid: u32) -> Option<[i32; 2]> {
    seat.monsters.get(&guid).map(|m| m.at)
}

fn alive(seat: &Seat, guid: u32) -> bool {
    seat.monsters.get(&guid).is_some_and(|m| m.alive)
}

/// The cell `extra` cells past `to`, on the line from `from`.
fn beyond(from: [i32; 2], to: [i32; 2], extra: i32) -> [i32; 2] {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let span = dx.abs().max(dy.abs()).max(1);
    [to[0] + dx * extra / span, to[1] + dy * extra / span]
}

fn note(seat: &Seat, steps: &mut Vec<String>, what: &str) {
    steps.push(format!("{what}: at {:?}, monsters alive {}", seat.position(), seat.monsters.values().filter(|m| m.alive).count()));
}

/// Teeth at `guid` until it dies (at most `casts` casts); true once it died.
fn teeth_kill(seat: &mut Seat, guid: u32, casts: u32) -> bool {
    for _ in 0..casts {
        let Some(at) = monster_at(seat, guid) else { return false };
        if !alive(seat, guid) {
            return true;
        }
        cast_at(seat, at);
        settle(seat, 8);
    }
    settle(seat, 10);
    !alive(seat, guid)
}

/// Exchanges until `guid` is a corpse (its 0x69 mode 9); false when the budget ran out.
fn wait_corpse(seat: &mut Seat, guid: u32) -> bool {
    until_tapped(seat, 60, |_| CORPSES.with(|corpses| corpses.borrow().contains(&guid)))
}

fn sorc_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    if !to_arena(seat, data, steps) {
        return;
    }
    for (skill, name) in [(FIRE_BOLT, "fire bolt"), (ICE_BOLT, "ice bolt")] {
        select_right(seat, skill);
        for cast in 0..3 {
            let Some((guid, _)) = engage(seat, 8, &BTreeSet::new(), steps) else { return };
            cast_on(seat, UNIT_MONSTER, guid);
            settle(seat, SETTLE);
            note(seat, steps, &format!("{name} #{cast} on {guid}"));
        }
    }
}

fn nec_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    if !to_arena(seat, data, steps) {
        return;
    }
    let mut skip = BTreeSet::new();
    // 1. Teeth kills, Revive raises the corpse (the life roll reaches the wire in the 0xAC of
    //    the revived unit and its later hit percentages).
    for (corpse_skill, name) in [(REVIVE, "revive"), (CORPSE_EXPLOSION, "corpse explosion")] {
        select_right(seat, TEETH);
        let Some((guid, _)) = engage(seat, 7, &skip, steps) else { return };
        skip.insert(guid);
        let killed = teeth_kill(seat, guid, 12);
        steps.push(format!("teeth on {guid}: killed {killed}"));
        if !killed {
            continue;
        }
        let corpse = wait_corpse(seat, guid);
        steps.push(format!("corpse of {guid} (mode 9): {corpse}"));
        select_right(seat, corpse_skill);
        cast_on(seat, UNIT_MONSTER, guid);
        settle(seat, 30);
        note(seat, steps, &format!("{name} on the corpse of {guid}"));
    }
    // 2. Revive on a champion, unique or superunique corpse.
    let special = seat.monsters.iter().filter(|(g, m)| m.alive && !skip.contains(*g)).find_map(|(&g, _)| unique_kind(g).map(|k| (g, k)));
    let Some((guid, kind)) = special else {
        steps.push("no champion, unique or superunique in view: the Revive refusal is not reached".into());
        return;
    };
    steps.push(format!("special {guid} ({kind})"));
    select_right(seat, TEETH);
    let reached = until_tapped(seat, ENGAGE_BUDGET, |seat| {
        let (Some(at), Some(position)) = (monster_at(seat, guid), seat.position()) else { return true };
        if distance(position, at) <= 7 {
            return true;
        }
        seat.approach(short_of(position, at, 6), 1);
        false
    });
    if !reached || !teeth_kill(seat, guid, 30) {
        steps.push(format!("STOP: the {kind} {guid} was not killed: {}", seat.summary()));
        return;
    }
    let corpse = wait_corpse(seat, guid);
    steps.push(format!("corpse of {guid} (mode 9): {corpse}"));
    select_right(seat, REVIVE);
    cast_on(seat, UNIT_MONSTER, guid);
    settle(seat, 30);
    note(seat, steps, &format!("revive on the {kind} corpse of {guid}"));
}

fn pal_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    if !to_arena(seat, data, steps) {
        return;
    }
    select_right(seat, BLESSED_HAMMER);
    for cast in 0..3 {
        let Some((guid, monster)) = engage(seat, 3, &BTreeSet::new(), steps) else { return };
        cast_at(seat, monster.at);
        settle(seat, 30);
        note(seat, steps, &format!("blessed hammer #{cast} toward {guid}"));
    }
}

fn barb_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    if !to_arena(seat, data, steps) {
        return;
    }
    // Leap from the common arrival cell before the pack moves, keeping distance
    // constant for the landing time comparison.
    select_right(seat, LEAP_ATTACK);
    let from = seat.position().unwrap();
    let to = [from[0] + 6, from[1]];
    cast_at(seat, to);
    settle(seat, SETTLE);
    note(seat, steps, &format!("leap attack at {to:?} from {from:?}"));
    select_right(seat, WHIRLWIND);
    for cast in 0..2 {
        let Some((guid, monster)) = engage(seat, 4, &BTreeSet::new(), steps) else { return };
        let from = seat.position().unwrap();
        let to = beyond(from, monster.at, 4);
        cast_at(seat, to);
        settle(seat, SETTLE);
        note(seat, steps, &format!("whirlwind #{cast} through {guid} to {to:?}"));
    }
    select_right(seat, LEAP_ATTACK);
    for cast in 0..2 {
        let Some((guid, _)) = engage(seat, 8, &BTreeSet::new(), steps) else { return };
        cast_on(seat, UNIT_MONSTER, guid);
        settle(seat, SETTLE);
        note(seat, steps, &format!("leap attack #{cast} on {guid}"));
    }
    select_right(seat, LEAP);
    for cast in 0..2 {
        let from = seat.position().unwrap();
        let to = [from[0] - 8, from[1] + 2 - 4 * cast];
        cast_at(seat, to);
        settle(seat, SETTLE);
        note(seat, steps, &format!("leap #{cast} from {from:?} to {to:?}"));
    }
}

fn druid_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    if !to_arena(seat, data, steps) {
        return;
    }
    for (skill, name) in [(FIRESTORM, "firestorm"), (TWISTER, "twister")] {
        select_right(seat, skill);
        for cast in 0..2 {
            let Some((guid, monster)) = engage(seat, 8, &BTreeSet::new(), steps) else { return };
            cast_at(seat, monster.at);
            settle(seat, SETTLE);
            note(seat, steps, &format!("{name} #{cast} at {guid}"));
        }
    }
    select_right(seat, ARCTIC_BLAST);
    let Some((guid, monster)) = engage(seat, 5, &BTreeSet::new(), steps) else { return };
    channel_at(seat, monster.at, 12);
    settle(seat, 10);
    note(seat, steps, &format!("arctic blast at {guid}"));
    select_right(seat, VOLCANO);
    let Some((guid, monster)) = engage(seat, 8, &BTreeSet::new(), steps) else { return };
    cast_at(seat, monster.at);
    settle(seat, 30);
    note(seat, steps, &format!("volcano at {guid}"));
    select_right(seat, ARMAGEDDON);
    let at = seat.position().unwrap();
    cast_at(seat, at);
    settle(seat, 60);
    note(seat, steps, "armageddon");
}

fn assn_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    if !to_arena(seat, data, steps) {
        return;
    }
    select_right(seat, BLADE_SENTINEL);
    for cast in 0..2 {
        let Some((guid, monster)) = engage(seat, 5, &BTreeSet::new(), steps) else { return };
        let from = seat.position().unwrap();
        let to = beyond(from, monster.at, 5);
        cast_at(seat, to);
        settle(seat, 30);
        note(seat, steps, &format!("blade sentinel #{cast} past {guid} to {to:?}"));
    }
    select_right(seat, BLADE_FURY);
    let Some((guid, monster)) = engage(seat, 6, &BTreeSet::new(), steps) else { return };
    channel_at(seat, monster.at, 10);
    settle(seat, 15);
    note(seat, steps, &format!("blade fury at {guid}"));
}

/// The scenario save: the hero's skills, the stats above, the Act I town and Dark Wood
/// waypoints, Akara and Kashya introduced (as the harness' saves).
fn hero_save(data: &Path, tables: &ItemSaveTables, hero: CharacterFixture, items: &[Item]) -> Vec<u8> {
    let mut save = with_npc_intros(live_save(hero, HERO_STATS, items, tables), 0x14);
    assert_eq!(&save[WAYPOINT_NORMAL_BITS - 2..WAYPOINT_NORMAL_BITS], &[0x02, 0x01]);
    for level in [1, usize::from(ARENA)] {
        let id = waypoint_id(data, level);
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    save
}

/// A hand axe in the right hand (body location 4): Whirlwind and Leap Attack take `mele`
/// (skills.txt itypea1).
fn right_hand_axe() -> Item {
    let mut axe = super::super::item_spells::stored(b"hax ", 0, 0, None, true);
    (axe.mode, axe.body_loc, axe.page) = (MODE_EQUIP, 4, 0);
    axe
}

fn skill_scenarios(data: &Path) -> Vec<Scenario> {
    let tables = item_tables(data);
    let only: Option<BTreeSet<String>> = env::var("D2_SERVER_SKILL_SERIES_ONLY").ok().map(|list| list.split(',').map(str::to_owned).collect());
    let all = vec![
        Scenario { name: "skill-sorc", character: SORC, save: hero_save(data, &tables, SORC, &[]), script: sorc_script },
        Scenario { name: "skill-nec", character: NEC, save: hero_save(data, &tables, NEC, &[]), script: nec_script },
        Scenario { name: "skill-pal", character: PAL, save: hero_save(data, &tables, PAL, &[]), script: pal_script },
        Scenario { name: "skill-barb", character: BARB, save: hero_save(data, &tables, BARB, &[right_hand_axe()]), script: barb_script },
        Scenario { name: "skill-druid", character: DRUID, save: hero_save(data, &tables, DRUID, &[]), script: druid_script },
        Scenario { name: "skill-assn", character: ASSN, save: hero_save(data, &tables, ASSN, &[]), script: assn_script },
    ];
    all.into_iter().filter(|s| only.as_ref().is_none_or(|only| only.contains(s.name))).collect()
}

/// The byte offsets of unit GUIDs in a server message of [`EFFECT_OPS`] (and 0x95 / 0xAC).
fn guid_offsets(msg: &[u8]) -> &'static [usize] {
    match (msg[0], msg.len()) {
        // op, unit type, guid
        (0x0a, 6) | (0x0c, 9) | (0x15, 11) | (0xa5, 8) | (0xa7, 7) | (0xa9, 7) => &[2],
        (0xa8 | 0xaa, n) if n >= 7 => &[2],
        // op, unit type, guid, skill, level, target type, target guid
        (0x4c, 16) => &[2, 10],
        (0x4d, 17) => &[2],
        // op, guid, ..., target guid
        (0x68, 21) => &[1, 11],
        (0x6a, 12) => &[1, 7],
        (0x67 | 0x69 | 0x6b | 0x6c | 0x6d | 0xac, _) => &[1],
        // op, param, skill, level, caster type, caster, target type, target
        (0xa3, 24) => &[7, 12],
        // op, assign, owner, corpse
        (0x8e, 11) => &[2, 6],
        _ => &[],
    }
}

/// Unit GUIDs replaced by their order of first appearance (1-based); 0 and 0xFFFFFFFF stay.
struct Canon {
    order: BTreeMap<u32, u32>,
}

impl Canon {
    fn new() -> Self {
        Self { order: BTreeMap::new() }
    }

    fn rewrite(&mut self, msg: &Msg) -> Msg {
        let mut out = msg.clone();
        if msg.c2s {
            if matches!((msg.bytes[0], msg.bytes.len()), (0x06 | 0x0d | 0x13, 9)) {
                self.patch(&mut out.bytes, 5);
            }
            return out;
        }
        for &at in guid_offsets(&msg.bytes) {
            if at + 4 <= msg.bytes.len() {
                self.patch(&mut out.bytes, at);
            }
        }
        out
    }

    fn patch(&mut self, bytes: &mut [u8], at: usize) {
        let guid = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        if guid == 0 || guid == u32::MAX {
            return;
        }
        let next = self.order.len() as u32 + 1;
        let id = *self.order.entry(guid).or_insert(next);
        bytes[at..at + 4].copy_from_slice(&(0xC000_0000 | id).to_le_bytes());
    }
}

/// The normalised messages with their host frame (the count of s2c 0x8F before each).
fn clocked(messages: &[Msg]) -> Vec<(u32, Msg)> {
    let mut clock = 0;
    let mut out = Vec::new();
    for msg in messages {
        if !msg.c2s && msg.bytes[0] == 0x8f {
            clock += 1;
        }
        let kept = normalise(std::slice::from_ref(msg));
        if let Some(msg) = kept.into_iter().next() {
            out.push((clock, msg));
        }
    }
    out
}

/// The cast segments: (label, entries "frame-offset dir hex") with GUIDs rewritten.
fn cast_segments(messages: &[Msg]) -> Vec<(String, Vec<Msg>)> {
    let mut canon = Canon::new();
    let mut out: Vec<(String, u32, Vec<Msg>)> = Vec::new();
    for (clock, msg) in clocked(messages) {
        let msg = canon.rewrite(&msg);
        if msg.c2s && CAST_OPS.contains(&msg.bytes[0]) {
            let label = format!("cast {} c2s {}", out.len() + 1, hex(&msg.bytes, 12));
            out.push((label, clock, Vec::new()));
        }
        let Some((_, start, list)) = out.last_mut() else { continue };
        let keep = msg.c2s || EFFECT_OPS.contains(&msg.bytes[0]);
        if keep {
            // The frame offset is carried as a leading pseudo byte pair so the lists compare
            // timing and content together.
            let offset = clock - *start;
            let mut bytes = vec![(offset >> 8) as u8, offset as u8];
            bytes.extend_from_slice(&msg.bytes);
            list.push(Msg { c2s: msg.c2s, bytes });
        }
    }
    out.into_iter().map(|(label, _, list)| (label, list)).collect()
}

/// Every own 0x95 with its frame relative to the first cast.
fn vitals(messages: &[Msg]) -> Vec<Msg> {
    let list = clocked(messages);
    let Some(start) = list.iter().find(|(_, m)| m.c2s && CAST_OPS.contains(&m.bytes[0])).map(|(c, _)| *c) else { return Vec::new() };
    list.into_iter()
        .filter(|(c, m)| *c >= start && !m.c2s && m.bytes[0] == 0x95)
        .map(|(c, m)| {
            let offset = c - start;
            let mut bytes = vec![(offset >> 8) as u8, offset as u8];
            bytes.extend_from_slice(&m.bytes);
            Msg { c2s: false, bytes }
        })
        .collect()
}

/// The skill-determined part of each cast window, free of monster AI noise: the caster's own
/// state ops in order (0xA7 set, 0xA8 set with stats, 0xA9 end; player unit type 0), the
/// states put on monsters (sorted, once each), the 0xA5 skill ends and whether a 0x95 in the
/// window shows less mana than the last 0x95 before the cast. The second list is the timing,
/// in wall-clock frames (`pings`, 40 ms) from the cast: each 0xA5 and each set / end of the
/// caster's skill delay (state 121).
fn cast_signals(messages: &[Msg], pings: &[u64]) -> Vec<(String, Vec<String>, Vec<(String, i64)>)> {
    let mana = |m: &Msg| {
        let mut word = [0u8; 8];
        word.copy_from_slice(&m.bytes[1..9]);
        (u64::from_le_bytes(word) >> 15) as u32 & 0x7fff
    };
    let at = |clock: u32| pings.get(clock as usize).or(pings.last()).copied().unwrap_or(0) as i64;
    let mut out: Vec<(String, u32, Option<u32>, Vec<String>, BTreeSet<u8>, bool, Vec<(String, i64)>)> = Vec::new();
    let mut last_mana = None;
    for (clock, msg) in clocked(messages) {
        let b = &msg.bytes;
        if msg.c2s && CAST_OPS.contains(&b[0]) {
            out.push((format!("cast {} c2s {}", out.len() + 1, hex(&b[..b.len().min(5)], 5)), clock, last_mana, Vec::new(), BTreeSet::new(), false, Vec::new()));
            continue;
        }
        if msg.c2s {
            continue;
        }
        if b[0] == 0x95 && b.len() >= 9 {
            let now = mana(&msg);
            if let Some((_, _, before, _, _, paid, _)) = out.last_mut()
                && before.is_some_and(|before| now < before)
            {
                *paid = true;
            }
            last_mana = Some(now);
            continue;
        }
        let Some((_, start, _, own, monster, _, timing)) = out.last_mut() else { continue };
        let frames = ((at(clock) - at(*start)) as f64 / 40_000.0).round() as i64;
        if matches!(b[0], 0xa7 | 0xa9) && b.len() >= 7 && b[1] == 0 && b[6] == 121 {
            timing.push((format!("delay {}", if b[0] == 0xa7 { "set" } else { "end" }), frames));
        }
        match b[0] {
            0xa7 | 0xa9 if b.len() >= 7 && b[1] == 0 => own.push(format!("{} {}", if b[0] == 0xa7 { "set" } else { "end" }, b[6])),
            0xa8 if b.len() >= 8 && b[1] == 0 => own.push(format!("set+stats {}", b[7])),
            0xa7 if b.len() >= 7 && b[1] == 1 => {
                monster.insert(b[6]);
            }
            0xa8 if b.len() >= 8 && b[1] == 1 => {
                monster.insert(b[7]);
            }
            0xa5 if b.len() >= 8 => {
                let skill = u16::from_le_bytes([b[6], b[7]]);
                own.push(format!("a5 skill {skill}"));
                timing.push((format!("a5 skill {skill}"), frames));
            }
            _ => {}
        }
    }
    out.into_iter()
        .map(|(label, _, _, mut own, monster, paid, timing)| {
            if !monster.is_empty() {
                own.push(format!("monster states {monster:?}"));
            }
            own.push(format!("mana paid {paid}"));
            (label, own, timing)
        })
        .collect()
}

/// Skill views of one scenario; verdict per view (true when equal).
/// The recorded time (µs) of every exchange's 0x6D (c2s chunks are unpacked; the scripted
/// client writes the ping last, so it ends its chunk). Index `k` is the exchange whose 0x8F
/// starts frame `k + 1` of [`clocked`].
fn ping_times(chunks: &[Chunk]) -> Vec<u64> {
    let mut times = vec![0];
    times.extend(chunks.iter().filter(|c| c.c2s && c.bytes.ends_with(&ADMISSION_PING)).map(|c| c.micros));
    times
}

/// Timing lists equal when the events match and every time is within two frames: one
/// exchange spans one host frame at the median and two at the 90th percentile in both series.
fn timing_equal(a: &[(String, i64)], b: &[(String, i64)]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|((la, fa), (lb, fb))| la == lb && (fa - fb).abs() <= 2)
}

fn compare_skills(report: &mut String, expected: &[Msg], rust: &[Msg], pings: (&[u64], &[u64])) -> BTreeMap<String, bool> {
    let mut verdicts = BTreeMap::new();
    let _ = writeln!(report, "skill views (GUIDs as first-appearance ids 0xC000_00nn, two leading bytes = frame offset from the cast):");
    let casts = |list: &[Msg]| list.iter().filter(|m| m.c2s && (CAST_OPS.contains(&m.bytes[0]) || m.bytes[0] == 0x0f)).cloned().collect::<Vec<_>>();
    let (mut ca, mut cb) = (Canon::new(), Canon::new());
    let ra: Vec<Msg> = casts(expected).iter().map(|m| ca.rewrite(m)).collect();
    let rb: Vec<Msg> = casts(rust).iter().map(|m| cb.rewrite(m)).collect();
    verdicts.insert("skill casts (client)".to_owned(), compare_lists(report, "skill casts (client 0x3C/0x05/0x06/0x0C/0x0D/0x0F)", &ra, &rb, 4));
    let (sa, sb) = (cast_segments(expected), cast_segments(rust));
    for (index, ((la, a), (lb, b))) in sa.iter().zip(&sb).enumerate() {
        let title = if la == lb { la.clone() } else { format!("{la} / {lb}") };
        verdicts.insert(format!("cast {:02}", index + 1), compare_lists(report, &title, a, b, 4));
    }
    if sa.len() != sb.len() {
        let _ = writeln!(report, "  cast counts differ: expected {}, rust {}", sa.len(), sb.len());
        verdicts.insert("cast count".to_owned(), false);
    }
    verdicts.insert("own vitals 0x95".to_owned(), compare_lists(report, "own vitals 0x95 from the first cast", &vitals(expected), &vitals(rust), 3));
    let _ = writeln!(report, "\nskill signals per cast (own state ops, monster states, 0xA5, mana paid), then the timing (0xA5 and skill delay, wall-clock 40 ms frames from the cast, equal within 2):");
    let (ga, gb) = (cast_signals(expected, pings.0), cast_signals(rust, pings.1));
    for (index, ((la, a, ta), (lb, b, tb))) in ga.iter().zip(&gb).enumerate() {
        let title = if la == lb { la.clone() } else { format!("{la} / {lb}") };
        let (same, same_timing) = (a == b, timing_equal(ta, tb));
        let _ = writeln!(report, "  {title}: signals {}, timing {}", if same { "EQUAL" } else { "DIFFERENT" }, if same_timing { "EQUAL" } else { "DIFFERENT" });
        let _ = writeln!(report, "    expected {a:?} {ta:?}");
        if !(same && same_timing) {
            let _ = writeln!(report, "    rust      {b:?} {tb:?}");
        }
        verdicts.insert(format!("signals {:02}", index + 1), same);
        verdicts.insert(format!("signal timing {:02}", index + 1), same_timing);
    }
    let _ = writeln!(report);
    verdicts
}

#[test]
#[ignore = "requires installed Legacy Diablo II data and the expected series (D2_SERVER_EXPECTED_SERIES)"]
fn skill_streams_match_the_expected_series() {
    let Some(data) = env::var_os("D2_SERVER_TEST_DATA") else {
        eprintln!("skill series: D2_SERVER_TEST_DATA unset, skipped");
        return;
    };
    let data = PathBuf::from(data);
    let Some(expected_dir) = env::var_os("D2_SERVER_EXPECTED_SERIES").map(PathBuf::from) else {
        eprintln!("skill series: D2_SERVER_EXPECTED_SERIES unset, skipped");
        return;
    };
    let out = env::var_os("D2_SERVER_SERIES_OUT").map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join(format!("skill-series-{}", std::process::id())));
    fs::create_dir_all(&out).unwrap();
    let mut report = format!(
        "# skill series comparison\n\nseed {SERIES_SEED}, token {SERIES_TOKEN}, arena level {ARENA}; normalisation N1-N4; skill views rewrite GUIDs to first-appearance ids\n\n"
    );
    let mut failures = Vec::new();
    let scenarios = skill_scenarios(&data);
    for scenario in &scenarios {
        let (server, address) = start_rust(scenario, &data, &out);
        let (chunks, rust_steps) = drive(scenario, address, &data);
        stop(server, scenario.name);
        let rust_path = out.join(format!("{}.rust.d2series", scenario.name));
        write_series(&rust_path, &chunks);

        fs::write(out.join(format!("{}.d2s", scenario.name)), &scenario.save).unwrap();
        let expected_path = expected_dir.join(format!("{}.expected.d2series", scenario.name));
        let (expected_chunks, rust_chunks) = (read_series(&expected_path), read_series(&rust_path));
        let (expected, rust) = (messages(&expected_chunks), messages(&rust_chunks));
        dump(&out.join(format!("{}.expected.txt", scenario.name)), &expected);
        dump(&out.join(format!("{}.rust.txt", scenario.name)), &rust);
        let _ = writeln!(report, "expected series ({}): {}", scenario.name, expected_path.display());
        let _ = writeln!(report, "rust steps ({}):", scenario.name);
        for step in &rust_steps {
            let _ = writeln!(report, "  {step}");
        }
        let mut verdicts = compare(&mut report, scenario.name, &expected, &rust);
        verdicts.extend(compare_skills(&mut report, &expected, &rust, (&ping_times(&expected_chunks), &ping_times(&rust_chunks))));
        for (view, equal) in verdicts {
            if !equal {
                failures.push(format!("{}: {view}", scenario.name));
            }
        }
        fs::write(out.join("report.md"), &report).unwrap();
    }
    fs::write(out.join("report.md"), &report).unwrap();
    eprintln!("skill series output: {}", out.display());
    eprintln!("skill series differing views: {failures:#?}");
}

#[test]
fn skill_series_views_rewrite_guids_and_clock_casts() {
    let msgs = vec![
        Msg { c2s: false, bytes: vec![0x8f; 33] },
        Msg { c2s: true, bytes: vec![0x0d, 1, 0, 0, 0, 0x2e, 0, 0, 0] },
        Msg { c2s: false, bytes: vec![0x8f; 33] },
        Msg { c2s: false, bytes: vec![0x0c, 1, 0x2e, 0, 0, 0, 0x06, 0x00, 0x40] },
        Msg { c2s: false, bytes: vec![0x8f; 33] },
        Msg { c2s: false, bytes: vec![0x69, 0x30, 0, 0, 0, 3, 1, 2, 3, 4, 0x20, 0] },
    ];
    let segments = cast_segments(&msgs);
    assert_eq!(segments.len(), 1);
    let list = &segments[0].1;
    assert_eq!(list[0].bytes, [0, 0, 0x0d, 1, 0, 0, 0, 1, 0, 0, 0xc0]);
    assert_eq!(list[1].bytes, [0, 1, 0x0c, 1, 1, 0, 0, 0xc0, 0x06, 0x00, 0x40]);
    assert_eq!(&list[2].bytes[..7], &[0, 2, 0x69, 2, 0, 0, 0xc0]);
    assert_eq!(slot(BLADE_FURY, ASSN_BASE), 15);
    assert_eq!(slot(REVIVE, NEC_BASE), 29);
}
