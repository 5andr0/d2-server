//! `serve-tcpip`: quest progress for every player of an open game. One player clears the Den of
//! Evil while a party member and a player outside the party stay in the encampment; the party
//! member then collects Akara's reward (the skill point). Each save the host returns carries the
//! quest bits of its player, and those bits load back on a rejoin.
//! One player frees Cain in Tristram over the Cairn Stones' portal: its party member completes
//! the quest with it, a player outside the party cannot complete it, and Cain stands in the
//! encampment for every player once the rescuer returns.
//! One player breaks the Hellforge: its party member in Act IV completes the quest and loses its
//! own soulstone, while a player outside the party keeps it and cannot complete the quest.
//!
//! Compare each player's quest flags and inventory with that player's role in the party.

use super::maze_warps::DEN_WARP_ROUTE;
use super::pvp::{LEVEL, leveled_save, party_command};
use super::act45_quests::{
    HELLFORGE_CLASS, INT_FORGE, PANDEMONIUM_FORTRESS, RIVER_OF_FLAME, ROF_WP_TO_HELLFORGE, SKILL_TELEPORT, SORC_STATS, SORC_TELEPORT_INDEX,
    FORGE_OPEN_BUDGET, cast_right_at, check_forge_placement, has_obj_mode, quest_item, select_right_skill, soulstone_guid,
};
use super::multiact::ROGUE_ENCAMPMENT;
use super::tcpip::{EXPANSION_GAME_FLAGS, data, item_codes, open_host, open_leave, open_seat};
use super::tcpip_worlds::{ENCAMPMENT_WAYPOINT_ROUTE, SAVED_ACT, take_waypoint, walk, waypoint_tables, with_waypoints};
use super::*;

include!("den_tour_route.rs");
include!("tristram_route.rs");

const DEN_KILLER: CharacterFixture = CharacterFixture {
    name: "DenKiller",
    ..PRIMARY_CHARACTER
};
const DEN_PARTNER: CharacterFixture = CharacterFixture {
    name: "DenPartner",
    ..SECONDARY_CHARACTER
};
const DEN_OUTSIDER: CharacterFixture = CharacterFixture {
    name: "DenOutsider",
    ..SECONDARY_CHARACTER
};
/// Strength 1000, dexterity 200 and 3000 life: the unarmed blows kill the Den's monsters in a
/// few hits, and their blows do not kill the player.
const DEN_KILLER_STATS: &[(u32, u32)] = &[
    (0, 1000),
    (1, 15),
    (2, 200),
    (3, 25),
    (6, 3000 << 8),
    (7, 3000 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, LEVEL),
];
/// The players who stay in the encampment.
const TOWN_STATS: &[(u32, u32)] = &[
    (0, 25),
    (1, 15),
    (2, 20),
    (3, 25),
    (6, 50 << 8),
    (7, 50 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, 1),
];

/// The save's Normal quest bank and the Den of Evil's two-byte record in it (quest 1).
const QUEST_RECORD: usize = 345;
const DEN_QUEST: usize = 1;
/// The Respec sub-quest Akara's Den reward opens (quest 41).
const RESPEC_QUEST: usize = 41;
const COMPLETED: u16 = 1 << 0;
const REWARD_AWAITS: u16 = 1 << 1;
const JUST_COMPLETED: u16 = 1 << 13;
const CANNOT_COMPLETE: u16 = 1 << 14;
const FINISHED_IN_PREVIOUS_GAME: u16 = 1 << 15;
/// The bits the checks read.
const CHECKED_BITS: u16 = COMPLETED | REWARD_AWAITS | JUST_COMPLETED | CANNOT_COMPLETE | FINISHED_IN_PREVIOUS_GAME;
/// The own-player sound of a completed quest.
const QUEST_DONE_SOUND: u16 = 0x23;

/// The class of the Blood Moor's warp into the Den (the entrance classes are 0 to 3).
const DEN_ENTRANCE_CLASSES: u8 = 3;
const UNIT_WARP: u32 = 5;
const ROUTE_BUDGET: u32 = 400;
const WARP_BUDGET: u32 = 600;
/// The exchanges the clearing of the Den may take.
const DEN_BUDGET: u32 = 20_000;
/// The other seats stay in town and cannot see the attacker's animation. Give
/// each unarmed swing time to reach its damage frame before issuing another
/// attack, including when a different monster moves into range.
const SWING_INTERVAL: u32 = 20;
/// The monsters within this many subtiles of the killer are hunted before the tour goes on.
const HUNT_REACH: i32 = 14;
/// Limit the time spent on a blocked chase.
const HUNT_GIVE_UP: u32 = 240;
/// A monster the rescuer has not come closer to in this many exchanges (out of its reach, as
/// behind a wall) is passed by.
const HUNT_STALL: u32 = 40;
/// Akara and the gossip message of her Den reward.
const AKARA: u16 = 0x94;
const AKARA_DEN_REWARD: u32 = 0x4C;
/// `newskills`: the unspent skill points.
const STAT_NEW_SKILLS: u32 = 5;
/// The exchanges each step of the talk with Akara gets.
const TALK_BUDGET: u32 = 300;

fn interact_warp(guid: u32) -> Vec<u8> {
    let mut packet = vec![0x13];
    packet.extend_from_slice(&UNIT_WARP.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

fn den_word(record: &[u8]) -> u16 {
    u16::from_le_bytes([record[2 * DEN_QUEST], record[2 * DEN_QUEST + 1]])
}

fn saved_den_word(save: &[u8]) -> u16 {
    den_word(&save[QUEST_RECORD..])
}

/// The Den word of the last 0x28 record the seat read.
fn sent_den_word(seat: &Seat) -> Option<u16> {
    seat.quest_records.last().map(|record| den_word(record))
}

/// The killer runs the encampment-to-Den route; false when a leg is not reached.
fn walk_to_den_warp(seats: &mut [&mut Seat; 3]) -> bool {
    for (index, &leg) in DEN_WARP_ROUTE.iter().enumerate() {
        let target = cell(leg);
        let reach = if index + 1 == DEN_WARP_ROUTE.len() { 3 } else { 4 };
        seats[0].order = None;
        let mut reached = false;
        for _ in 0..ROUTE_BUDGET {
            if seats[0].approach(target, reach) {
                reached = true;
                break;
            }
            exchange(seats);
        }
        if !reached {
            return false;
        }
    }
    true
}

/// The killer takes the nearest Den entrance warp; true once it stands at the Den's arrival.
fn enter_den(seats: &mut [&mut Seat; 3]) -> bool {
    let arrival = cell(DEN_ARRIVAL);
    for attempt in 0..WARP_BUDGET {
        let killer = &mut *seats[0];
        let here = killer.position().expect("placed");
        if distance(here, arrival) <= 8 {
            return true;
        }
        let warp = killer
            .warps
            .iter()
            .filter(|(_, (class, _))| *class <= DEN_ENTRANCE_CLASSES)
            .min_by_key(|(guid, (_, at))| (distance(here, *at), **guid))
            .map(|(&guid, &(_, at))| (guid, at));
        if let Some((guid, at)) = warp
            && killer.approach(at, 4)
            && attempt % 12 == 0
        {
            killer.send(&interact_warp(guid));
        }
        exchange(seats);
    }
    false
}

#[derive(Default)]
struct DenHunt {
    // Target, start of the chase and last attack order.
    attack: Option<(u32, u32, u32)>,
    // Retry a blocked chase if the monster moves or the tour brings us closer.
    blocked: BTreeMap<u32, ([i32; 2], i32)>,
}

#[derive(Debug, PartialEq)]
enum DenOrder {
    Wait,
    Attack(u32),
    Walk,
}

impl DenHunt {
    fn order(&mut self, monsters: &BTreeMap<u32, Monster>, allies: &BTreeSet<u32>, here: [i32; 2], now: u32, idle: u32) -> DenOrder {
        self.blocked.retain(|id, (at, gap)| monsters.get(id).is_some_and(|m| m.alive && m.at == *at && distance(here, *at) >= *gap));
        let pending = self.attack.filter(|(id, _, _)| monsters.get(id).is_some_and(|m| m.alive));
        if let Some((id, started, issued)) = pending {
            // A unit click runs to the monster and swings on arrival. A new run or
            // attack can interrupt that swing even if the click was much earlier.
            if now - issued < SWING_INTERVAL || (idle < SWING_INTERVAL && now - started < HUNT_GIVE_UP) {
                return DenOrder::Wait;
            }
            if now - started >= HUNT_GIVE_UP {
                let at = monsters[&id].at;
                self.blocked.insert(id, (at, distance(here, at)));
            }
        }

        // A nearer monster can block the way to a fleeing target. Reassess
        // between swings, keeping the previous target on equal distances.
        let nearest = monsters.iter()
            .filter(|(id, m)| m.alive && !allies.contains(id) && !self.blocked.contains_key(id) && !in_town(m.at))
            .map(|(&id, m)| (id, distance(here, m.at)))
            .filter(|&(_, gap)| gap <= HUNT_REACH)
            .min_by_key(|&(id, gap)| (gap, pending.is_none_or(|(target, _, _)| target != id), id));
        let Some((id, _)) = nearest else {
            self.attack = None;
            return DenOrder::Walk;
        };
        let started = pending.filter(|&(target, _, _)| target == id).map_or(now, |(_, start, _)| start);
        self.attack = Some((id, started, now));
        DenOrder::Attack(id)
    }
}

#[test]
fn den_hunt_finishes_the_approach_and_retries_blockers_and_revived_targets() {
    let mut hunt = DenHunt::default();
    let allies = BTreeSet::from([3]);
    let fallen = |x| Monster { at: [x, 0], alive: true, class: 19 };
    let mut monsters = BTreeMap::from([(1, fallen(10)), (3, fallen(1))]);
    let order = |hunt: &mut DenHunt, monsters: &BTreeMap<u32, Monster>, now, idle| hunt.order(monsters, &allies, [0, 0], now, idle);
    assert_eq!(order(&mut hunt, &monsters, 0, 0), DenOrder::Attack(1));
    monsters.insert(2, fallen(2));
    assert_eq!(order(&mut hunt, &monsters, 1, SWING_INTERVAL), DenOrder::Wait);
    assert_eq!(order(&mut hunt, &monsters, SWING_INTERVAL, 1), DenOrder::Wait);
    let stopped = 2 * SWING_INTERVAL;
    assert_eq!(order(&mut hunt, &monsters, stopped, SWING_INTERVAL), DenOrder::Attack(2));
    monsters.get_mut(&2).unwrap().alive = false;
    let chase = stopped + 1;
    assert_eq!(order(&mut hunt, &monsters, chase, 0), DenOrder::Attack(1));
    let blocked = chase + HUNT_GIVE_UP;
    assert_eq!(order(&mut hunt, &monsters, blocked, HUNT_GIVE_UP), DenOrder::Walk);
    monsters.insert(1, fallen(2));
    assert_eq!(order(&mut hunt, &monsters, blocked + 1, 0), DenOrder::Attack(1));
    monsters.get_mut(&1).unwrap().alive = false;
    assert_eq!(order(&mut hunt, &monsters, blocked + 2, 0), DenOrder::Walk);
    monsters.insert(1, fallen(10));
    assert_eq!(order(&mut hunt, &monsters, blocked + 3, 0), DenOrder::Attack(1));
    let again = blocked + 3 + HUNT_GIVE_UP;
    assert_eq!(order(&mut hunt, &monsters, again, HUNT_GIVE_UP), DenOrder::Walk);
    assert_eq!(hunt.order(&monsters, &allies, [8, 0], again + 1, 0), DenOrder::Attack(1));
}

/// The killer walks the Den tour forth and back and hunts every monster near it until its own
/// completion sound arrives. Returns whether it arrived.
fn clear_den(seats: &mut [&mut Seat; 3]) -> bool {
    let guid = seats[0].guid.expect("the killer's GUID");
    let allies = seats[0].hirelings();
    let mut hunt = DenHunt::default();
    let mut waypoint = 0_usize;
    let mut forward = true;
    // After a chase the killer walks its trail back to the last tour stop it reached: the way
    // from where the chase ended to the next stop can be walled off.
    let mut retracing = false;
    seats[0].trail.clear();
    for _ in 0..DEN_BUDGET {
        let killer = &mut *seats[0];
        if killer.sounds.contains(&(guid, QUEST_DONE_SOUND)) {
            return true;
        }
        assert!(!killer.dead(), "the killer died in the Den: {}", killer.summary());
        let here = killer.position().expect("placed");
        match hunt.order(&killer.monsters, &allies, here, killer.exchanges, killer.idle) {
            DenOrder::Wait => {}
            DenOrder::Attack(prey) => {
                killer.order = None;
                killer.attack(UNIT_MONSTER, prey);
                retracing = true;
            }
            DenOrder::Walk => {
                if retracing {
                    while killer.trail.last().is_some_and(|&point| distance(point, here) < 3) {
                        killer.trail.pop();
                    }
                    match killer.trail.last() {
                        Some(&back) => {
                            killer.approach(back, 1);
                        }
                        None => {
                            retracing = false;
                            killer.order = None;
                        }
                    }
                } else if killer.approach(cell(DEN_TOUR[waypoint]), 2) {
                    killer.order = None;
                    killer.trail.clear();
                    let last = DEN_TOUR.len() - 1;
                    if (forward && waypoint == last) || (!forward && waypoint == 0) {
                        // A turn gives the skipped monsters another chance.
                        forward = !forward;
                        hunt.blocked.clear();
                    }
                    waypoint = if forward { waypoint + 1 } else { waypoint - 1 };
                }
            }
        }
        exchange(seats);
    }
    eprintln!("Den tour stopped at waypoint {waypoint}, forward {forward}, retracing {retracing}, attack {:?}, blocked {:?}", hunt.attack, hunt.blocked);
    false
}

fn npc_command(opcode: u8, npc: u32) -> Vec<u8> {
    let mut packet = vec![opcode];
    packet.extend_from_slice(&UNIT_MONSTER.to_le_bytes());
    packet.extend_from_slice(&npc.to_le_bytes());
    packet
}

/// C->S 0x31: the gossip message `message` of the NPC `npc`.
fn npc_gossip(npc: u32, message: u32) -> Vec<u8> {
    let mut packet = vec![0x31];
    packet.extend_from_slice(&npc.to_le_bytes());
    packet.extend_from_slice(&message.to_le_bytes());
    packet
}

/// The partner walks from the town start to Akara's corner of the encampment (the open route
/// first: the straight line runs into the camp fences), greets her (0x13 until her 0x27, then
/// 0x2F) and returns her GUID.
fn greet_akara(seats: &mut [&mut Seat; 3]) -> Option<u32> {
    let spokes = LIVE_ROUTE[..8].iter().map(|&p| cell(p)).chain([[4532, 4612]]);
    for spoke in spokes {
        seats[1].order = None;
        seat_until(seats, 1, 120, |seat| seat.approach(spoke, 2));
    }
    let akara = seats[1].monsters.iter().find(|(_, m)| m.class == AKARA && m.alive).map(|(&guid, _)| guid)?;
    seats[1].order = None;
    if !seat_until(seats, 1, TALK_BUDGET, |seat| seat.approach(seat.monsters[&akara].at, 5)) {
        return None;
    }
    let infos = seats[1].npc_infos.len();
    let mut attempt = 0_u32;
    let greeted = seat_until(seats, 1, TALK_BUDGET, |seat| {
        if seat.npc_infos[infos..].iter().any(|&(_, guid, _)| guid == akara) {
            return true;
        }
        if attempt % 12 == 0 {
            seat.send(&npc_command(0x13, akara));
        }
        attempt += 1;
        false
    });
    if !greeted {
        return None;
    }
    seats[1].send(&npc_command(0x2F, akara));
    for _ in 0..4 {
        exchange(seats);
    }
    Some(akara)
}

/// Three players in a created game: the killer and its party partner, and a player outside
/// the party. The killer clears the Den of Evil while the other two stay in the encampment.
/// The last kill completes the quest for the killer and the partner (just completed, reward
/// waiting, the completion sound) and closes it for the outsider (cannot complete). The partner
/// then walks to Akara and takes the reward over the gossip: one skill point, the Den completed
/// and the Respec quest opened (just completed, reward waiting), which its next 0x28 shows.
/// Every save returned at the leave carries those bits and the skill point; joined again, the
/// quest bits of the last game are cleared and a waiting reward is marked as finished in a
/// previous game.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_den_of_evil_completes_for_every_player() {
    let data = data();
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    // The first kill reconciles level with experience. The class thresholds
    // follow the record count and the level-cap row in the Legacy table.
    let experience = LegacyArchives::open(data_path, true).unwrap().read(r"data\global\excel\experience.bin").unwrap().unwrap().bytes;
    let offset = 4 + LEVEL as usize * 32 + usize::from(DEN_KILLER.class_id) * 4;
    let starting_xp = u32::from_le_bytes(experience[offset..offset + 4].try_into().unwrap());
    let mut stats = DEN_KILLER_STATS.to_vec();
    stats.push((STAT_EXPERIENCE, starting_xp));
    let killer_save = leveled_save(DEN_KILLER, &stats, LEVEL as u8, &tables);
    let partner_save = live_save(DEN_PARTNER, TOWN_STATS, &[], &tables);
    let outsider_save = live_save(DEN_OUTSIDER, TOWN_STATS, &[], &tables);
    let mut fails = Vec::new();

    let (server, address) = open_host(&[]);
    let mut killer = open_seat(address, true, DEN_KILLER.name, DEN_KILLER.class_id, &killer_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut killer]);
    let mut partner = open_seat(address, false, DEN_PARTNER.name, DEN_PARTNER.class_id, &partner_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut killer, &mut partner]);
    let mut outsider = open_seat(address, false, DEN_OUTSIDER.name, DEN_OUTSIDER.class_id, &outsider_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut killer, &mut partner, &mut outsider]);
    for _ in 0..3 {
        exchange(&mut [&mut killer, &mut partner, &mut outsider]);
    }
    let guids = [killer.guid.unwrap(), partner.guid.unwrap(), outsider.guid.unwrap()];

    killer.send(&party_command(6, guids[1]));
    for _ in 0..2 {
        exchange(&mut [&mut killer, &mut partner, &mut outsider]);
    }
    partner.send(&party_command(8, guids[0]));
    for _ in 0..3 {
        exchange(&mut [&mut killer, &mut partner, &mut outsider]);
    }

    let started = std::time::Instant::now();
    let mut seats = [&mut killer, &mut partner, &mut outsider];
    assert!(walk_to_den_warp(&mut seats), "the route to the Den warp: {}", seats[0].summary());
    assert!(enter_den(&mut seats), "the Den entrance: {}", seats[0].summary());
    let walked = (seats[0].exchanges, started.elapsed());
    let cleared = clear_den(&mut seats);
    eprintln!(
        "tcpip den: the walk to the Den {} exchanges ({:?}), the clearing {} exchanges ({:?})",
        walked.0,
        walked.1,
        seats[0].exchanges - walked.0,
        started.elapsed() - walked.1
    );
    for _ in 0..12 {
        exchange(&mut seats);
    }
    if !cleared {
        let left: Vec<_> = seats[0].monsters.iter().filter(|(_, m)| m.alive && distance(m.at, cell(DEN_ARRIVAL)) < 200).collect();
        fails.push(format!("no completion sound for the killer; living Den monsters {left:?}: {}", seats[0].summary()));
    }

    // In the game: the sound and the 0x28 of each player.
    let expected = [
        ("killer", REWARD_AWAITS | JUST_COMPLETED, true),
        ("partner", REWARD_AWAITS | JUST_COMPLETED, true),
        ("outsider", CANNOT_COMPLETE, false),
    ];
    for (seat, (role, bits, sound)) in seats.iter().zip(expected) {
        let guid = seat.guid.unwrap();
        if seat.sounds.contains(&(guid, QUEST_DONE_SOUND)) != sound {
            fails.push(format!("{role}: completion sound {sound} expected, sounds {:?}", seat.sounds));
        }
        let sent = sent_den_word(seat).map(|word| word & CHECKED_BITS);
        if sent != Some(bits) {
            fails.push(format!("{role}: the Den record of the last 0x28 {sent:04x?}, expected {bits:04x}"));
        }
    }

    // The partner collects Akara's reward: the skill point (0x1D), and after a quest log
    // refresh (0x40) the record with the Den completed and the Respec quest opened.
    let reward_from = seats[1].attributes.len();
    match greet_akara(&mut seats) {
        None => fails.push(format!("partner: Akara not reached or not greeted: {}", seats[1].summary())),
        Some(akara) => {
            seats[1].send(&npc_gossip(akara, AKARA_DEN_REWARD));
            let point = seat_until(&mut seats, 1, 60, |seat| seat.attributes[reward_from..].contains(&(STAT_NEW_SKILLS as u8, 1)));
            if !point {
                fails.push(format!("partner: no newskills 1 after the reward gossip: {:?}", &seats[1].attributes[reward_from..]));
            }
            seats[1].send(&npc_command(0x30, akara));
            for _ in 0..4 {
                exchange(&mut seats);
            }
            let records = seats[1].quest_records.len();
            seats[1].send(&[0x40]);
            if !seat_until(&mut seats, 1, 60, |seat| seat.quest_records.len() > records) {
                fails.push("partner: no 0x28 after the 0x40 refresh".into());
            }
        }
    }
    let rewarded = [(DEN_QUEST, COMPLETED | JUST_COMPLETED), (RESPEC_QUEST, REWARD_AWAITS | JUST_COMPLETED)];
    for (quest, bits) in rewarded {
        let sent = sent_quest_word(seats[1], quest).map(|word| word & CHECKED_BITS);
        if sent != Some(bits) {
            fails.push(format!("partner rewarded: quest {quest} of the last 0x28 {sent:04x?}, expected {bits:04x}"));
        }
    }

    // The saves returned at the leave.
    let outsider_left = open_leave(&mut *seats[2]);
    let partner_left = open_leave(&mut *seats[1]);
    let killer_left = open_leave(&mut *seats[0]);
    stop(server, "tcpip den");
    let saves = [&killer_left, &partner_left, &outsider_left];
    let saved_bits = [REWARD_AWAITS | JUST_COMPLETED, COMPLETED | JUST_COMPLETED, CANNOT_COMPLETE];
    for (save, ((role, _, _), bits)) in saves.iter().zip(expected.into_iter().zip(saved_bits)) {
        let word = saved_den_word(save) & CHECKED_BITS;
        if word != bits {
            fails.push(format!("{role}: the saved Den record {word:04x}, expected {bits:04x}"));
        }
    }

    let respec = saved_quest_word(&partner_left, RESPEC_QUEST) & CHECKED_BITS;
    if respec != REWARD_AWAITS | JUST_COMPLETED {
        fails.push(format!("partner: the saved Respec record {respec:04x}"));
    }
    let killer_stats = saved_state(&killer_left, &tables).0;
    let level = killer_stats.get(&12).copied().unwrap_or_default();
    let xp = killer_stats.get(&STAT_EXPERIENCE).copied().unwrap_or_default();
    if level < LEVEL || xp <= starting_xp {
        fails.push(format!("killer: saved level {level} and {xp} experience after fighting from level {LEVEL} and {starting_xp} experience"));
    }

    // Only the partner claims the skill point. Neither town player fights.
    let stayed = [(&saves[1], &partner_save, "partner", 1), (&saves[2], &outsider_save, "outsider", 0)];
    for (save, before, role, reward) in stayed {
        let stat = |save: &[u8]| saved_state(save, &tables).0.get(&STAT_NEW_SKILLS).copied().unwrap_or(0);
        let points = stat(before) + reward;
        let saved = stat(save);
        if saved != points {
            fails.push(format!("{role}: saved newskills {saved}, expected {points}"));
        }
    }

    // Joined again: the bits of the last game are cleared, a waiting reward is finished in a
    // previous game, and the next save keeps that.
    let (server, address) = open_host(&["--game-name", "Rejoin"]);
    let fixtures = [DEN_KILLER, DEN_PARTNER, DEN_OUTSIDER];
    let mut rejoined: Vec<Seat> = Vec::new();
    for (fixture, save) in fixtures.iter().zip(saves) {
        rejoined.push(open_seat(address, false, fixture.name, fixture.class_id, save, EXPANSION_GAME_FLAGS));
        let mut seated: Vec<&mut Seat> = rejoined.iter_mut().collect();
        until_ready(&mut seated);
    }
    for _ in 0..4 {
        let mut seated: Vec<&mut Seat> = rejoined.iter_mut().collect();
        exchange(&mut seated);
    }
    let reloaded = [
        ("killer", REWARD_AWAITS | FINISHED_IN_PREVIOUS_GAME),
        ("partner", COMPLETED),
        ("outsider", 0),
    ];
    let respec = sent_quest_word(&rejoined[1], RESPEC_QUEST).map(|word| word & CHECKED_BITS);
    if respec != Some(REWARD_AWAITS | FINISHED_IN_PREVIOUS_GAME) {
        fails.push(format!("partner rejoined: the Respec record of the last 0x28 {respec:04x?}"));
    }
    for (seat, (role, bits)) in rejoined.iter().zip(reloaded) {
        let sent = sent_den_word(seat).map(|word| word & CHECKED_BITS);
        if sent != Some(bits) {
            fails.push(format!("{role} rejoined: the Den record of the last 0x28 {sent:04x?}, expected {bits:04x}"));
        }
    }
    let mut again = Vec::new();
    for seat in rejoined.iter_mut().rev() {
        again.push(open_leave(seat));
    }
    again.reverse();
    stop(server, "tcpip den rejoin");
    for (save, (role, bits)) in again.iter().zip(reloaded) {
        let word = saved_den_word(save) & CHECKED_BITS;
        if word != bits {
            fails.push(format!("{role} rejoined: the saved Den record {word:04x}, expected {bits:04x}"));
        }
    }
    assert!(fails.is_empty(), "{} failures:\n{}", fails.len(), fails.join("\n"));
}

const FORGE_SMASHER: CharacterFixture = CharacterFixture {
    name: "ForgeSmasher",
    class_id: 1,
    ..PRIMARY_CHARACTER
};
const FORGE_PARTNER: CharacterFixture = CharacterFixture {
    name: "ForgePartner",
    ..SECONDARY_CHARACTER
};
const FORGE_OUTSIDER: CharacterFixture = CharacterFixture {
    name: "ForgeOutsider",
    ..SECONDARY_CHARACTER
};
/// Hell's Forge's two-byte record in the Normal quest bank (quest 27).
const FORGE_QUEST: usize = 27;
const SOULSTONE: [u8; 4] = *b"mss ";
const HAMMER: [u8; 4] = *b"hfh ";
/// The exchanges the forge gets to break after the stone is placed.
const FORGE_STRIKE_BUDGET: u32 = 60;
/// The exchanges the forge's gem and rune drops get after it breaks.
const FORGE_DROP_BUDGET: u32 = 110;
/// The forge drops one gem for each player who completed it and one rune.
const FORGE_DROPS: usize = 5;

/// The `quest` record of the last 0x28 the seat read.
fn sent_quest_word(seat: &Seat, quest: usize) -> Option<u16> {
    seat.quest_records.last().map(|record| u16::from_le_bytes([record[2 * quest], record[2 * quest + 1]]))
}

fn saved_quest_word(save: &[u8], quest: usize) -> u16 {
    u16::from_le_bytes([save[QUEST_RECORD + 2 * quest], save[QUEST_RECORD + 2 * quest + 1]])
}

/// The smasher walks the route to the forge, teleporting toward a leg it does not reach on foot.
fn walk_to_forge(seats: &mut [&mut Seat; 3]) {
    for &leg in ROF_WP_TO_HELLFORGE {
        let mut reached = false;
        let mut cooldown = 0u32;
        for attempt in 0..ROUTE_BUDGET {
            let smasher = &mut *seats[0];
            if smasher.position().is_some_and(|at| distance(at, leg) <= 4) {
                reached = true;
                break;
            }
            if cooldown > 0 {
                cooldown -= 1;
            } else if attempt > 0 && attempt % 35 == 0 {
                smasher.send(&cast_right_at(leg));
                cooldown = 12;
            } else if smasher.approach(leg, 4) {
                reached = true;
                break;
            }
            exchange(seats);
        }
        assert!(reached, "the forge route leg {leg:?}: {}", seats[0].summary());
    }
}

/// The smasher places its soulstone on the forge and breaks it with three strikes of the
/// equipped hammer; returns the forge's guid.
fn break_forge(seats: &mut [&mut Seat; 3]) -> u32 {
    let (forge, forge_at) = seats[0]
        .objects
        .iter()
        .find(|(_, (class, _))| *class == HELLFORGE_CLASS)
        .map(|(&guid, &(_, at))| (guid, at))
        .unwrap_or_else(|| panic!("the Hellforge in sight: {}", seats[0].summary()));
    for attempt in 0..50 {
        if seats[0].approach(forge_at, 3) {
            break;
        }
        if attempt == 20 {
            seats[0].send(&cast_right_at([forge_at[0] + 2, forge_at[1]]));
        }
        exchange(seats);
    }
    let stones = seats.each_ref().map(|seat| soulstone_guid(seat));
    let starts = seats.each_ref().map(|seat| seat.log.as_ref().unwrap().len());
    seats[0].send(&interact_object(forge));
    for _ in 0..FORGE_OPEN_BUDGET {
        exchange(seats);
    }
    for (index, seat) in seats.iter().enumerate() {
        let log = &seat.log.as_ref().unwrap()[starts[index]..];
        check_forge_placement(log, forge, &stones, (index == 0).then(|| seat.guid.unwrap()));
    }
    let from = seats[0].log.as_ref().unwrap().len();
    for attempt in 0..FORGE_STRIKE_BUDGET {
        if has_obj_mode(&seats[0].log.as_ref().unwrap()[from..], forge, 3) {
            break;
        }
        if attempt % 6 == 0 {
            seats[0].send(&interact_object(forge));
        }
        exchange(seats);
    }
    forge
}

fn owns(seat: &Seat, code: [u8; 4]) -> bool {
    seat.owned.values().any(|&(owned, _)| owned == code)
}

/// The seat's quest items: guid and code.
fn quest_items(seat: &Seat) -> Vec<(u32, [u8; 4])> {
    seat.owned.iter().filter(|(_, (code, _))| [SOULSTONE, HAMMER].contains(code)).map(|(&guid, &(code, _))| (guid, code)).collect()
}

/// The owner's 0x9D actions on `guid` among the item messages from `from` on.
fn item_actions(seat: &Seat, from: usize, guid: u32) -> Vec<u8> {
    seat.item_messages[from..]
        .iter()
        .filter_map(|frame| match ServerMessage::decode(frame) {
            Ok(ServerMessage::ItemOwned(item)) if item.item_id == guid => Some(item.action),
            _ => None,
        })
        .collect()
}

/// Three players stand in Act IV: the smasher carrying Mephisto's Soulstone and the equipped
/// Hellforge Hammer, its party partner and a player outside the party, each of the other two
/// carrying a soulstone of its own. The smasher takes the waypoint to the River of Flame, places
/// its soulstone on the Hellforge and breaks it with three strikes. The quest completes for the
/// smasher and for the partner in Act IV (just completed, reward waiting), which loses its own
/// soulstone, and closes for the outsider (cannot complete), which keeps it. The forge drops its
/// gems and rune; the 0x28 records and the saves returned at the leave carry the same.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_hellforge_completes_for_the_party_and_takes_its_quest_items() {
    let data = data();
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = waypoint_tables(data_path, &[PANDEMONIUM_FORTRESS, RIVER_OF_FLAME]);
    let in_act_four = |mut save: Vec<u8>, waypoints: &[u8]| {
        save[SAVED_ACT] = 0x80 | 3;
        with_waypoints(save, waypoints)
    };
    let smasher_items = [
        quest_item(&tables, &SOULSTONE, true, MODE_STORED, 0, 1, 0, 0, None, None),
        quest_item(&tables, &HAMMER, false, MODE_EQUIP, 4, 0, 0, 0, None, Some(55)),
    ];
    let mut smasher_save = live_save(FORGE_SMASHER, SORC_STATS, &smasher_items, &tables);
    smasher_save[0x2b] = 20;
    let skills = smasher_save.windows(2).position(|w| w == b"if").expect("the skill header");
    smasher_save[skills + 2 + SORC_TELEPORT_INDEX] = 1;
    let smasher_save = in_act_four(smasher_save, &[wp_ids[&PANDEMONIUM_FORTRESS], wp_ids[&RIVER_OF_FLAME]]);
    let soulstone = [quest_item(&tables, &SOULSTONE, true, MODE_STORED, 0, 1, 0, 0, None, None)];
    let partner_save = in_act_four(live_save(FORGE_PARTNER, TOWN_STATS, &soulstone, &tables), &[]);
    let outsider_save = in_act_four(live_save(FORGE_OUTSIDER, TOWN_STATS, &soulstone, &tables), &[]);
    let mut fails = Vec::new();

    let (server, address) = open_host(&[]);
    let mut smasher = open_seat(address, true, FORGE_SMASHER.name, FORGE_SMASHER.class_id, &smasher_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut smasher]);
    let mut partner = open_seat(address, false, FORGE_PARTNER.name, FORGE_PARTNER.class_id, &partner_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut smasher, &mut partner]);
    let mut outsider = open_seat(address, false, FORGE_OUTSIDER.name, FORGE_OUTSIDER.class_id, &outsider_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut smasher, &mut partner, &mut outsider]);
    for seat in [&mut smasher, &mut partner, &mut outsider] {
        seat.log = Some(Vec::new());
    }
    for _ in 0..3 {
        exchange(&mut [&mut smasher, &mut partner, &mut outsider]);
    }
    assert!(owns(&smasher, SOULSTONE) && owns(&smasher, HAMMER), "the smasher's quest items: {}", smasher.summary());
    assert!(owns(&partner, SOULSTONE) && owns(&outsider, SOULSTONE), "the soulstones of the others");
    let guids = [smasher.guid.unwrap(), partner.guid.unwrap(), outsider.guid.unwrap()];

    smasher.send(&party_command(6, guids[1]));
    for _ in 0..2 {
        exchange(&mut [&mut smasher, &mut partner, &mut outsider]);
    }
    partner.send(&party_command(8, guids[0]));
    for _ in 0..3 {
        exchange(&mut [&mut smasher, &mut partner, &mut outsider]);
    }

    let carried: Vec<Vec<(u32, [u8; 4])>> = [&smasher, &partner, &outsider].iter().map(|seat| quest_items(seat)).collect();
    let items_from: Vec<usize> = [&smasher, &partner, &outsider].iter().map(|seat| seat.item_messages.len()).collect();
    let mut seats = [&mut smasher, &mut partner, &mut outsider];
    take_waypoint(&mut seats, 0, &wp_classes, RIVER_OF_FLAME);
    seats[0].send(&select_right_skill(SKILL_TELEPORT));
    for _ in 0..6 {
        exchange(&mut seats);
    }
    walk_to_forge(&mut seats);
    let ground_before = seats[0].ground.len();
    let partner_stone = soulstone_guid(seats[1]);
    let partner_from = seats[1].log.as_ref().unwrap().len();
    let forge = break_forge(&mut seats);
    for _ in 0..FORGE_DROP_BUDGET {
        if seats[0].ground.len().saturating_sub(ground_before) >= FORGE_DROPS {
            break;
        }
        exchange(&mut seats);
    }
    if !has_obj_mode(seats[0].log.as_ref().unwrap(), forge, 3) {
        fails.push(format!("the forge did not break: {}", seats[0].summary()));
    }
    let drops = seats[0].ground.len().saturating_sub(ground_before);
    if drops < FORGE_DROPS {
        fails.push(format!("the forge dropped {drops} items, expected {FORGE_DROPS}"));
    }

    // The partner in town loses the stored stone before receiving the completion updates.
    let updates: Vec<_> = seats[1].log.as_ref().unwrap()[partner_from..].iter()
        .filter_map(|frame| ServerMessage::decode(frame).ok())
        .filter(|message| match message {
            ServerMessage::ItemOwned(item) => item.item_id == partner_stone,
            ServerMessage::QuestItemState(q) => q.quest == INT_FORGE && q.state == 13,
            ServerMessage::QuestInfo(info) => info.unit_type == 6,
            ServerMessage::UniqueEvent(event) => event.event == 14,
            _ => false,
        }).collect();
    if !matches!(updates.as_slice(), [
        ServerMessage::ItemOwned(item), ServerMessage::QuestItemState(_),
        ServerMessage::QuestInfo(_), ServerMessage::UniqueEvent(_),
    ] if item.owner_id == guids[1] && item.action == 5) {
        fails.push(format!("partner's stone removal and forge completion: {updates:?}"));
    }

    // In the game: the 0x28 of each player and the removal of its quest items (a stored one
    // leaves its container, 0x9D action 5; the equipped hammer is taken off, action 8).
    let expected = [
        ("smasher", REWARD_AWAITS | JUST_COMPLETED, false),
        ("partner", REWARD_AWAITS | JUST_COMPLETED, false),
        ("outsider", CANNOT_COMPLETE, true),
    ];
    for (index, (seat, (role, bits, keeps_soulstone))) in seats.iter().zip(expected).enumerate() {
        let sent = sent_quest_word(seat, FORGE_QUEST).map(|word| word & CHECKED_BITS);
        if sent != Some(bits) {
            fails.push(format!("{role}: the forge record of the last 0x28 {sent:04x?}, expected {bits:04x}"));
        }
        for &(guid, code) in &carried[index] {
            let actions = item_actions(seat, items_from[index], guid);
            let removal = if code == HAMMER { 8 } else { 5 };
            let kept = code == SOULSTONE && keeps_soulstone;
            if actions.contains(&removal) == kept {
                fails.push(format!("{role}: {} kept {kept} expected, 0x9D actions {actions:?}", String::from_utf8_lossy(&code)));
            }
        }
    }

    let outsider_left = open_leave(&mut *seats[2]);
    let partner_left = open_leave(&mut *seats[1]);
    let smasher_left = open_leave(&mut *seats[0]);
    stop(server, "tcpip forge");
    for (save, (role, bits, keeps_soulstone)) in [&smasher_left, &partner_left, &outsider_left].iter().zip(expected) {
        let word = saved_quest_word(save, FORGE_QUEST) & CHECKED_BITS;
        if word != bits {
            fails.push(format!("{role}: the saved forge record {word:04x}, expected {bits:04x}"));
        }
        let codes = item_codes(save, &tables);
        if codes.contains(&SOULSTONE) != keeps_soulstone || codes.contains(&HAMMER) {
            fails.push(format!("{role}: the saved quest items {codes:?}"));
        }
    }
    assert!(fails.is_empty(), "{} failures:\n{}", fails.len(), fails.join("\n"));
}

const RESCUER: CharacterFixture = CharacterFixture {
    name: "CainRescuer",
    ..PRIMARY_CHARACTER
};
const RESCUE_PARTNER: CharacterFixture = CharacterFixture {
    name: "CainPartner",
    ..SECONDARY_CHARACTER
};
const RESCUE_OUTSIDER: CharacterFixture = CharacterFixture {
    name: "CainOutsider",
    ..SECONDARY_CHARACTER
};
/// The Search for Cain's two-byte record in the Normal quest bank (quest 4).
const CAIN_QUEST: usize = 4;
const STONY_FIELD: u8 = 0x04;
const TRISTRAM: u8 = 0x26;
/// The deciphered Scroll of Inifuss, which shows the stone order and opens the stones.
const DECIPHERED_SCROLL: [u8; 4] = *b"bkd ";
const FULL_REJUVENATION: [u8; 4] = *b"rvl ";
const FIRST_CAIRN_STONE: u16 = 0x11;
const RED_PORTAL_CLASS: u16 = 0x3C;
const GIBBET_CLASS: u16 = 0x1A;
const CAIN_TRISTRAM: u16 = 0x92;
const CAIN_TOWN: u16 = 0x109;
/// The sound the player who freed Cain hears.
const CAIN_FREED_SOUND: u16 = 0x30;
/// The exchanges a fight along a route gets.
const FIGHT_BUDGET: u32 = 15000;
/// The exchanges each stone, the portal, the gibbet and Cain get.
const RESCUE_BUDGET: u32 = 400;
/// A unit this far from the portal it took stands in the other level.
const LEVEL_JUMP: i32 = 1000;
/// The cage the freed Cain leaves behind.
const CAIN_CAGE: u16 = 0xBD;
/// The fire objects (small, medium, large) of the Fallen camps: a player beside one burns for a
/// share of its life on each touch.
const FIRES: std::ops::RangeInclusive<u16> = 160..=162;
/// A monster this close to a fire is not hunted: the fight would hold the rescuer in the flames.
const FIRE_CLEARANCE: i32 = 4;
/// The exchanges the freed Cain gets to place his cage and leave.
const CAIN_WALK_BUDGET: u32 = 1200;

/// Runs `step` for the seat `who` once per exchange of all three until it returns true, at most
/// `budget` times.
fn seat_until(seats: &mut [&mut Seat; 3], who: usize, budget: u32, mut step: impl FnMut(&mut Seat) -> bool) -> bool {
    for _ in 0..budget {
        if step(&mut *seats[who]) {
            return true;
        }
        exchange(seats);
    }
    false
}

/// The stone classes in the order the 0x50 type 4 gives (each slot is a class past 0x11).
fn stone_order(log: &[Vec<u8>]) -> Option<Vec<u16>> {
    let frame = log.iter().rev().find(|f| f.len() == 15 && f[0] == 0x50 && f[1..3] == [4, 0])?;
    Some((0..5).map(|slot| FIRST_CAIRN_STONE + u16::from_le_bytes([frame[3 + 2 * slot], frame[4 + 2 * slot]])).collect())
}

/// Both legs draw from the same belt. Drink below half the best life seen and wait for
/// recovery before drinking again. Several exchanges can share the same life report.
struct RescueBelt {
    potions: Vec<u32>,
    peak_life: u32,
    awaiting_recovery: bool,
}

impl RescueBelt {
    fn drink_if_hurt(&mut self, seat: &mut Seat) {
        let Some(&(life, _)) = seat.lives.last() else { return };
        self.peak_life = self.peak_life.max(life);
        if life * 2 >= self.peak_life {
            self.awaiting_recovery = false;
        } else if life > 0 && !self.awaiting_recovery && let Some(guid) = self.potions.pop() {
            eprintln!("tcpip tristram: using rejuvenation {guid} at {life} life after {} exchanges", seat.exchanges);
            seat.send(&use_belt(guid));
            self.awaiting_recovery = true;
        }
    }
}

/// Keep fighting the same monster while it stays near the current route point.
/// A chase must not move the search area into the next pack. At the destination
/// clear the whole area around the objective, even on the far side of it.
fn rescue_target(
    candidates: impl Iterator<Item = (u32, [i32; 2])>,
    hunted: Option<u32>,
    here: [i32; 2],
    route: &[[i32; 2]],
    next: usize,
    clear: i32,
) -> Option<u32> {
    candidates
        .filter(|&(_, at)| match route.get(next) {
            Some(&point) => distance(point, at) <= HUNT_REACH && distance(here, at) <= HUNT_REACH,
            None => distance(*route.last().unwrap(), at) <= clear,
        })
        .min_by_key(|&(guid, at)| (Some(guid) != hunted, distance(here, at), guid))
        .map(|(guid, _)| guid)
}

#[test]
fn rescue_hunts_stay_on_route_even_when_the_target_moves() {
    let route = [[0, 0], [8, 0]];
    let here = [0, HUNT_REACH];
    let near = (1, [0, HUNT_REACH - 2]);
    let fleeing = (2, [0, HUNT_REACH + 1]);
    let pick = |hunted| rescue_target([near, fleeing].into_iter(), hunted, here, &route, 0, HUNT_REACH * 2);
    assert_eq!(pick(None), Some(1));
    assert_eq!(pick(Some(2)), Some(1));
    assert_eq!(rescue_target([fleeing].into_iter(), Some(2), here, &route, 0, HUNT_REACH * 2), None);

    let far_side = (3, [8, -HUNT_REACH]);
    let outside = (4, [8, HUNT_REACH + 1]);
    let clear = |radius| rescue_target([far_side, outside].into_iter(), Some(4), here, &route, route.len(), radius);
    assert_eq!(clear(HUNT_REACH), Some(3));
    assert_eq!(clear(HUNT_REACH * 2), Some(4));
}

/// The rescuer (seat 0) walks `route` and fights nearby monsters along it,
/// then clears the objective. A monster it does not come closer to in
/// `HUNT_STALL` exchanges, or does not kill in `HUNT_GIVE_UP`, is passed by. The classes in
/// `spared`, and monsters within `FIRE_CLEARANCE` of a fire, are never attacked.
fn fight_along(seats: &mut [&mut Seat; 3], route: &[[i32; 2]], clear: i32, spared: &[u16], belt: &mut RescueBelt) -> bool {
    let mut skip = seats[0].hirelings();
    let mut spent: BTreeMap<u32, u32> = BTreeMap::new();
    let mut closest: BTreeMap<u32, (i32, u32)> = BTreeMap::new();
    let mut next_attack = 0;
    let mut hunted: Option<u32> = None;
    let mut next = 0;
    for _ in 0..FIGHT_BUDGET {
        let seat = &mut *seats[0];
        assert!(
            !seat.dead(),
            "the rescuer died: {}; jumps {:?}; life changes {:?}; last hits {:?}",
            seat.summary(),
            jumps(seat),
            seat.lives.windows(2).filter(|w| w[0].0 != w[1].0).map(|w| w[1]).collect::<Vec<_>>(),
            &seat.player_hits[seat.player_hits.len().saturating_sub(12)..]
        );
        belt.drink_if_hurt(seat);
        let here = seat.position().expect("placed");
        let end = next >= route.len();
        let fires: Vec<[i32; 2]> = seat.objects.values().filter(|(class, _)| FIRES.contains(class)).map(|&(_, at)| at).collect();
        let burning = |at: [i32; 2]| fires.iter().any(|&fire| distance(fire, at) <= FIRE_CLEARANCE);
        let candidates = seat
            .monsters
            .iter()
            .filter(|(guid, m)| m.alive && !skip.contains(guid) && !spared.contains(&m.class) && !burning(m.at))
            .map(|(&guid, m)| (guid, m.at));
        match rescue_target(candidates, hunted, here, route, next, clear) {
            Some(prey) => {
                if hunted != Some(prey) {
                    hunted = Some(prey);
                    seat.order = None;
                }
                let at = seat.monsters[&prey].at;
                let time = spent.entry(prey).or_default();
                *time += 1;
                let gap = distance(here, at);
                let (best, stale) = closest.entry(prey).or_insert((gap, 0));
                if gap < *best || gap <= 2 {
                    *best = gap.min(*best);
                    *stale = 0;
                } else {
                    *stale += 1;
                }
                if *time > HUNT_GIVE_UP || *stale > HUNT_STALL {
                    skip.insert(prey);
                    hunted = None;
                    seat.order = None;
                } else if seat.approach(at, 2) && seat.exchanges >= next_attack {
                    seat.attack(UNIT_MONSTER, prey);
                    next_attack = seat.exchanges + SWING_INTERVAL;
                }
            }
            None if end => return true,
            None => {
                if hunted.take().is_some() {
                    seat.order = None;
                }
                if seat.approach(route[next], 2) {
                    seat.order = None;
                    next += 1;
                }
            }
        }
        exchange(seats);
    }
    false
}

/// The rescuer opens each Cairn Stone in `order` (0x13 until the stone's mode 1).
fn open_stones(seats: &mut [&mut Seat; 3], order: &[u16]) -> Result<(), String> {
    for &class in order {
        let Some((guid, at)) = seats[0].objects.iter().find(|(_, (c, _))| *c == class).map(|(&guid, &(_, at))| (guid, at)) else {
            return Err(format!("stone {class:#x} not seen"));
        };
        let from = seats[0].log.as_ref().unwrap().len();
        let mut attempt = 0_u32;
        seats[0].order = None;
        let opened = seat_until(seats, 0, RESCUE_BUDGET, |seat| {
            if has_obj_mode(&seat.log.as_ref().unwrap()[from..], guid, 1) {
                return true;
            }
            if seat.approach(at, 3) && attempt % 10 == 0 {
                seat.send(&interact_object(guid));
            }
            attempt += 1;
            false
        });
        if !opened {
            return Err(format!("stone {class:#x} ({guid}) did not open: {}", seats[0].summary()));
        }
    }
    Ok(())
}

/// The red portal the seat sees nearest `near`.
fn red_portal_near(seat: &Seat, near: [i32; 2]) -> Option<u32> {
    seat.objects
        .iter()
        .filter(|(_, (class, at))| *class == RED_PORTAL_CLASS && distance(*at, near) < 40)
        .min_by_key(|(_, (_, at))| distance(*at, near))
        .map(|(&guid, _)| guid)
}

/// The rescuer takes the portal `portal` (0x13 until it stands in the other level).
fn take_portal(seats: &mut [&mut Seat; 3], portal: u32) -> bool {
    let at = seats[0].objects[&portal].1;
    let mut attempt = 0_u32;
    let mut clicks = Vec::new();
    seats[0].order = None;
    let taken = seat_until(seats, 0, RESCUE_BUDGET, |seat| {
        if seat.position().is_some_and(|here| distance(here, at) > LEVEL_JUMP) {
            return true;
        }
        if seat.approach(at, 3) && attempt % 8 == 0 {
            seat.send(&interact_object(portal));
            clicks.push(seat.exchanges);
        }
        attempt += 1;
        false
    });
    for _ in 0..4 {
        exchange(seats);
    }
    eprintln!("tcpip tristram: portal {portal} clicked at {clicks:?}, jumps {:?}", jumps(seats[0]));
    taken
}

/// The seat's position jumps of more than `LEVEL_JUMP`: from, to, the message that moved it and
/// its exchange.
fn jumps(seat: &Seat) -> Vec<String> {
    seat.samples
        .windows(2)
        .zip(&seat.sources[1..])
        .filter_map(|(pair, &(opcode, exchange))| {
            let at = |sample: &Sample| match *sample {
                Sample::At(at) | Sample::Warp(at) => at,
            };
            let (from, to) = (at(&pair[0]), at(&pair[1]));
            (distance(from, to) > LEVEL_JUMP).then(|| format!("{from:?} -> {to:?} by {opcode:02x} at {exchange}"))
        })
        .collect()
}

/// Each seat asks for its quest log (0x40) and reads the new 0x28.
fn refresh_quest_logs(seats: &mut [&mut Seat; 3]) -> Vec<bool> {
    let records: Vec<usize> = seats.iter().map(|seat| seat.quest_records.len()).collect();
    for seat in seats.iter_mut() {
        seat.send(&[0x40]);
    }
    for _ in 0..40 {
        if seats.iter().zip(&records).all(|(seat, &before)| seat.quest_records.len() > before) {
            break;
        }
        exchange(seats);
    }
    seats.iter().zip(&records).map(|(seat, &before)| seat.quest_records.len() > before).collect()
}

/// Three players in a created game: the rescuer and its party partner, and a player outside the
/// party. The rescuer, with the deciphered scroll and the Stony Field waypoint, reads the stone
/// order (0x3E, 0x50 type 4), opens the Cairn Stones in that order, takes the red portal they
/// open to Tristram, fights to Cain's gibbet and opens it. The gibbet completes the quest for
/// the rescuer and its partner in Act I (just completed, reward waiting) and closes it for the
/// outsider (cannot complete); Cain appears at the gibbet and the rescuer hears the rescue sound.
/// Back in the encampment over a Town Portal scroll read beside the gibbet, Cain stands in town
/// for every player, and each save the host returns carries the quest bits of its player.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_tristram_rescue_completes_for_every_player() {
    let data = data();
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = waypoint_tables(data_path, &[ROGUE_ENCAMPMENT, STONY_FIELD]);
    let mut items = vec![quest_item(&tables, &DECIPHERED_SCROLL, true, MODE_STORED, 0, 1, 0, 0, None, None), belt_town_portal_scroll(0)];
    items.extend((1..=3).map(|slot| Item { code: FULL_REJUVENATION, ..belt_potion(slot) }));
    // The first kill recomputes the level from experience. Legacy experience.bin
    // starts with a count, then the level caps and one row per level (seven classes and ExpRatio).
    let experience = LegacyArchives::open(data_path, true).unwrap().read(r"data\global\excel\experience.bin").unwrap().unwrap().bytes;
    let offset = 4 + LEVEL as usize * 32 + usize::from(RESCUER.class_id) * 4;
    let starting_xp = u32::from_le_bytes(experience[offset..offset + 4].try_into().unwrap());
    let mut stats = DEN_KILLER_STATS.to_vec();
    stats.push((STAT_EXPERIENCE, starting_xp));
    let mut rescuer_save = live_save(RESCUER, &stats, &items, &tables);
    rescuer_save[0x2b] = LEVEL as u8;
    let rescuer_save = with_waypoints(rescuer_save, &[wp_ids[&ROGUE_ENCAMPMENT], wp_ids[&STONY_FIELD]]);
    let partner_save = live_save(RESCUE_PARTNER, TOWN_STATS, &[], &tables);
    let outsider_save = live_save(RESCUE_OUTSIDER, TOWN_STATS, &[], &tables);
    let mut fails = Vec::new();

    let (server, address) = open_host(&[]);
    let mut rescuer = open_seat(address, true, RESCUER.name, RESCUER.class_id, &rescuer_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut rescuer]);
    let mut partner = open_seat(address, false, RESCUE_PARTNER.name, RESCUE_PARTNER.class_id, &partner_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut rescuer, &mut partner]);
    let mut outsider = open_seat(address, false, RESCUE_OUTSIDER.name, RESCUE_OUTSIDER.class_id, &outsider_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut rescuer, &mut partner, &mut outsider]);
    rescuer.log = Some(Vec::new());
    for _ in 0..3 {
        exchange(&mut [&mut rescuer, &mut partner, &mut outsider]);
    }
    let guids = [rescuer.guid.unwrap(), partner.guid.unwrap(), outsider.guid.unwrap()];
    rescuer.send(&party_command(6, guids[1]));
    for _ in 0..2 {
        exchange(&mut [&mut rescuer, &mut partner, &mut outsider]);
    }
    partner.send(&party_command(8, guids[0]));
    for _ in 0..3 {
        exchange(&mut [&mut rescuer, &mut partner, &mut outsider]);
    }

    let started = std::time::Instant::now();
    let mut seats = [&mut rescuer, &mut partner, &mut outsider];
    let bkd = seats[0].owned.iter().find(|(_, (code, _))| *code == DECIPHERED_SCROLL).map(|(&guid, _)| guid);
    let bkd = bkd.unwrap_or_else(|| panic!("the rescuer's deciphered scroll: {}", seats[0].summary()));
    let from = seats[0].log.as_ref().unwrap().len();
    let mut read = vec![0x3E];
    read.extend_from_slice(&bkd.to_le_bytes());
    seats[0].send(&read);
    for _ in 0..4 {
        exchange(&mut seats);
    }
    let order = stone_order(&seats[0].log.as_ref().unwrap()[from..]).expect("the stone order (0x50 type 4)");

    walk(&mut seats, 0, &ENCAMPMENT_WAYPOINT_ROUTE);
    take_waypoint(&mut seats, 0, &wp_classes, STONY_FIELD);
    let potions: Vec<_> = seats[0]
        .owned
        .iter()
        .filter(|(_, (code, mode))| *code == FULL_REJUVENATION && *mode == ItemMode::InBelt)
        .map(|(&guid, _)| guid)
        .collect();
    assert_eq!(potions.len(), 3, "the rescuer's belt: {}", seats[0].summary());
    let peak_life = seats[0].lives.iter().map(|&(life, _)| life).max().unwrap_or_default();
    let mut belt = RescueBelt { potions, peak_life, awaiting_recovery: false };
    assert!(fight_along(&mut seats, STONY_ROUTE, HUNT_REACH * 2, &[], &mut belt), "the route to the Cairn Stones: {}", seats[0].summary());
    if let Err(error) = open_stones(&mut seats, &order) {
        panic!("the Cairn Stones in the order {order:02x?}: {error}");
    }
    let stones = *STONY_ROUTE.last().unwrap();
    let mut portal = None;
    seat_until(&mut seats, 0, RESCUE_BUDGET, |seat| {
        portal = red_portal_near(seat, stones);
        portal.is_some()
    });
    let portal = portal.unwrap_or_else(|| panic!("no red portal at the Cairn Stones: {}", seats[0].summary()));
    assert!(take_portal(&mut seats, portal), "the red portal to Tristram: {}", seats[0].summary());
    let in_tristram = seats[0].areas.contains(&TRISTRAM) && seats[0].position().is_some_and(|here| distance(here, TRISTRAM_PORTAL) < 100);
    assert!(in_tristram, "the rescuer is not at the Tristram portal: {}", seats[0].summary());
    eprintln!("tcpip tristram: Tristram reached after {} exchanges ({:?})", seats[0].exchanges, started.elapsed());
    if seats.iter().any(|seat| seat.monsters.values().any(|m| m.class == CAIN_TOWN)) {
        fails.push("a town Cain before the rescue".into());
    }

    // The gibbet: the 0x28 of the rescuer, then Cain beside it and the rescue sound.
    assert!(fight_along(&mut seats, TRISTRAM_ROUTE, HUNT_REACH, &[], &mut belt), "the route to the gibbet: {}", seats[0].summary());
    let gibbet = seats[0]
        .objects
        .iter()
        .filter(|(_, (class, at))| *class == GIBBET_CLASS && distance(*at, GIBBET_AT) < 10)
        .map(|(&guid, &(_, at))| (guid, at))
        .next();
    let (gibbet, gibbet_at) = gibbet.unwrap_or_else(|| panic!("no gibbet near {GIBBET_AT:?}: {}", seats[0].summary()));
    let mut attempt = 0_u32;
    seats[0].order = None;
    let opened = seat_until(&mut seats, 0, RESCUE_BUDGET, |seat| {
        if sent_quest_word(seat, CAIN_QUEST).is_some_and(|word| word & REWARD_AWAITS != 0) {
            return true;
        }
        if seat.approach(gibbet_at, 3) && attempt % 10 == 0 {
            seat.send(&interact_object(gibbet));
        }
        attempt += 1;
        false
    });
    if !opened {
        fails.push(format!("the gibbet {gibbet} did not complete the quest: {}", seats[0].summary()));
    }
    let freed = seat_until(&mut seats, 0, RESCUE_BUDGET, |seat| {
        seat.monsters.values().any(|m| m.class == CAIN_TRISTRAM && distance(m.at, gibbet_at) < 12)
    });
    if !freed {
        fails.push(format!("no Cain beside the gibbet: {}", seats[0].summary()));
    }
    seat_until(&mut seats, 0, 40, |seat| seat.sounds.contains(&(guids[0], CAIN_FREED_SOUND)));
    if !seats[0].sounds.contains(&(guids[0], CAIN_FREED_SOUND)) {
        fails.push(format!("rescuer: no rescue sound {CAIN_FREED_SOUND:#x}, sounds {:?}", seats[0].sounds));
    }

    // The quest log of each player in the game.
    let expected = [
        ("rescuer", REWARD_AWAITS | JUST_COMPLETED),
        ("partner", REWARD_AWAITS | JUST_COMPLETED),
        ("outsider", CANNOT_COMPLETE),
    ];
    let refreshed = refresh_quest_logs(&mut seats);
    for ((seat, (role, bits)), refreshed) in seats.iter().zip(expected).zip(refreshed) {
        let sent = sent_quest_word(seat, CAIN_QUEST).map(|word| word & CHECKED_BITS);
        if !refreshed || sent != Some(bits) {
            fails.push(format!("{role}: the Cain record of the 0x28 after 0x40 {sent:04x?} (new 0x28: {refreshed}), expected {bits:04x}"));
        }
    }

    // The freed Cain walks out, places his cage and leaves: the town Cain waits for the next
    // entry into the encampment.
    let caged = seat_until(&mut seats, 0, CAIN_WALK_BUDGET, |seat| seat.objects.values().any(|&(class, _)| class == CAIN_CAGE));
    let cain = |seat: &Seat| seat.monsters.iter().filter(|(_, m)| m.class == CAIN_TRISTRAM).map(|(&guid, &m)| (guid, m)).collect::<Vec<_>>();
    if !caged {
        let near: Vec<_> = seats[0].objects.iter().filter(|(_, (_, at))| distance(*at, GIBBET_AT) < 15).collect();
        fails.push(format!("no cage of the freed Cain, Cain {:?}, objects near the gibbet {near:?}: {}", cain(&*seats[0]), seats[0].summary()));
    }
    let left = seat_until(&mut seats, 0, CAIN_WALK_BUDGET, |seat| !seat.monsters.values().any(|m| m.class == CAIN_TRISTRAM && m.alive));
    if !left {
        fails.push(format!("the freed Cain did not leave, Cain {:?}", cain(&*seats[0])));
    }

    // Back to the encampment over the belt's Town Portal scroll, read beside the gibbet.
    let scroll = seats[0].owned.iter().find(|(_, (code, mode))| code == b"tsc " && *mode == ItemMode::InBelt).map(|(&guid, _)| guid);
    let scroll = scroll.unwrap_or_else(|| panic!("the rescuer's belt scroll: {}", seats[0].summary()));
    let known: BTreeSet<u32> = seats[0].objects.keys().copied().collect();
    seats[0].send(&use_belt(scroll));
    let mut home = None;
    seat_until(&mut seats, 0, RESCUE_BUDGET, |seat| {
        let here = seat.position().expect("placed");
        home = seat
            .objects
            .iter()
            .find(|(guid, (class, at))| *class == TOWN_PORTAL && !known.contains(guid) && distance(*at, here) < 10)
            .map(|(&guid, _)| guid);
        home.is_some()
    });
    let home = home.unwrap_or_else(|| panic!("no town portal beside the rescuer: {}", seats[0].summary()));
    assert!(take_portal(&mut seats, home), "the town portal: {}", seats[0].summary());
    let at_home = seats[0].position().is_some_and(in_town);
    assert!(at_home, "the rescuer is not in the encampment: {}", seats[0].summary());
    for (who, role) in ["rescuer", "partner", "outsider"].into_iter().enumerate() {
        if !seat_until(&mut seats, who, RESCUE_BUDGET, |seat| seat.monsters.values().any(|m| m.class == CAIN_TOWN && m.alive)) {
            fails.push(format!("{role}: no Cain in the encampment: {}", seats[who].summary()));
        }
    }
    eprintln!("tcpip tristram: back in the encampment after {} exchanges ({:?})", seats[0].exchanges, started.elapsed());

    // The saves returned at the leave.
    let outsider_left = open_leave(&mut *seats[2]);
    let partner_left = open_leave(&mut *seats[1]);
    let rescuer_left = open_leave(&mut *seats[0]);
    stop(server, "tcpip tristram");
    let (saved_stats, saved_items) = saved_state(&rescuer_left, &tables);
    let level = saved_stats.get(&12).copied().unwrap_or_default();
    let xp = saved_stats.get(&STAT_EXPERIENCE).copied().unwrap_or_default();
    if level < LEVEL || xp <= starting_xp {
        fails.push(format!("rescuer: saved level {level} and {xp} experience after fighting from level {LEVEL} and {starting_xp} experience"));
    }
    let remaining = saved_items.into_iter().filter(|&(code, _)| code == FULL_REJUVENATION).count();
    if remaining != belt.potions.len() {
        fails.push(format!("rescuer: {remaining} saved rejuvenations, expected {}", belt.potions.len()));
    }
    for (save, (role, bits)) in [&rescuer_left, &partner_left, &outsider_left].into_iter().zip(expected) {
        let word = saved_quest_word(save, CAIN_QUEST) & CHECKED_BITS;
        if word != bits {
            fails.push(format!("{role}: the saved Cain record {word:04x}, expected {bits:04x}"));
        }
    }
    assert!(fails.is_empty(), "{} failures:\n{}", fails.len(), fails.join("\n"));
}
