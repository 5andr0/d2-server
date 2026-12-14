//! `serve-tcpip`: act changes, joins while the others are in another act, waypoints and a party's
//! town portal over the TCP/IP hosting path. The act scenario is the serve-character one
//! (`multiact::play_multi_act`); the clients create or join with 0x67/0x68 and get their saves
//! back in 0xB3 parts.
//!
//! Check which players can follow a portal and which rooms each client sees.

use super::multiact::{self, LUT_GHOLEIN, MULTI_ALPHA, MULTI_BETA, ROGUE_ENCAMPMENT, WAYPOINT_NORMAL_BITS};
use super::pvp;
use super::tcpip::{EXPANSION_GAME_FLAGS, data, item_codes, open_host, open_leave, open_seat};
use super::*;
use d2_gs::d2gs_messages::{ClientMessage, c2s};

/// The Normal difficulty byte of the save: 0x80 and the act the character stands in.
pub(super) const SAVED_ACT: usize = 0xa8;
const COLD_PLAINS: u8 = 0x03;
/// Sound in the 0x2C response to refused portal use.
const SOUND_PORTAL_REFUSED: u16 = 0x13;
const WORLD_BUDGET: u32 = 350;
/// Open cells from the Rogue Encampment start to its waypoint (`[4499, 4609]`) on the live seed.
pub(super) const ENCAMPMENT_WAYPOINT_ROUTE: [[i32; 2]; 3] = [[4481, 4628], [4496, 4627], [4498, 4617]];

const GAMMA: CharacterFixture = CharacterFixture { name: "TcpGamma", ..PRIMARY_CHARACTER };
const DELTA: CharacterFixture = CharacterFixture { name: "TcpDelta", ..SECONDARY_CHARACTER };
const CASTER: CharacterFixture = CharacterFixture { name: "TcpCaster", ..PRIMARY_CHARACTER };
const MEMBER: CharacterFixture = CharacterFixture { name: "TcpMember", ..SECONDARY_CHARACTER };
const STRANGER: CharacterFixture = CharacterFixture { name: "TcpStranger", class_id: 4, ..PRIMARY_CHARACTER };

/// The waypoint id of each of `levels` (`levels.bin`) and the waypoint object classes
/// (`objects.bin` operate function 23).
pub(super) fn waypoint_tables(data: &Path, levels: &[u8]) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let ids = levels
        .iter()
        .map(|&level| {
            let id = levels_bytes[4 + usize::from(level) * 0x220 + 0xe4];
            assert_ne!(id, 0xff, "level {level:#x} has no waypoint");
            (level, id)
        })
        .collect();
    let objects_bytes = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let count = u32::from_le_bytes(objects_bytes[..4].try_into().unwrap()) as usize;
    let classes = (0..count).filter(|class| objects_bytes[4 + class * 0x1c0 + 0x1b3] == 23).map(|class| class as u16).collect();
    (ids, classes)
}

fn save_has_waypoint(save: &[u8], id: u8) -> bool {
    save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] & (1 << (id % 8)) != 0
}

fn menu_has_waypoint(menu: &[u8], id: u8) -> bool {
    menu[7 + usize::from(id / 8)] & (1 << (id % 8)) != 0
}

/// The save with exactly the Normal waypoints `ids` enabled.
pub(super) fn with_waypoints(mut save: Vec<u8>, ids: &[u8]) -> Vec<u8> {
    save[WAYPOINT_NORMAL_BITS..WAYPOINT_NORMAL_BITS + 5].fill(0);
    for &id in ids {
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    save
}

/// Exchanges every seat until `done` holds, at most `budget` frames.
pub(super) fn until(seats: &mut [&mut Seat], what: &str, budget: u32, mut done: impl FnMut(&mut [&mut Seat]) -> bool) {
    for _ in 0..budget {
        if done(seats) {
            return;
        }
        exchange(seats);
    }
    panic!("{what}: not within {budget} frames: {:#?}", seats.iter().map(|seat| seat.summary()).collect::<Vec<_>>());
}

pub(super) fn walk(seats: &mut [&mut Seat], who: usize, route: &[[i32; 2]]) {
    for &step in route {
        seats[who].order = None;
        let what = format!("{} at {step:?}", seats[who].name);
        until(seats, &what, WORLD_BUDGET, |seats| seats[who].approach(step, 2));
    }
}

/// Interacts with the nearest waypoint until its 0x63 arrives; returns the waypoint and the menu.
fn open_waypoint(seats: &mut [&mut Seat], who: usize, classes: &BTreeSet<u16>) -> (u32, Vec<u8>) {
    let from = seats[who].log.as_ref().expect("a logged seat").len();
    let mut attempt = 0;
    let mut menu = None;
    let what = format!("{}'s 0x63", seats[who].name);
    until(seats, &what, WORLD_BUDGET, |seats| {
        let seat = &mut *seats[who];
        menu = seat.log.as_ref().unwrap()[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63).cloned();
        if menu.is_some() {
            return true;
        }
        let at = seat.position().expect("placed");
        let nearest = seat
            .objects
            .iter()
            .filter(|(_, (class, _))| classes.contains(class))
            .min_by_key(|(_, (_, object))| distance(at, *object))
            .map(|(&guid, &(_, object))| (guid, object));
        if let Some((guid, object)) = nearest
            && seat.approach(object, 4)
            && attempt % 10 == 0
        {
            seat.send(&interact_object(guid));
        }
        attempt += 1;
        false
    });
    let menu = menu.unwrap();
    (u32::from_le_bytes(menu[1..5].try_into().unwrap()), menu)
}

/// 0x49 to `dest` in the same act: the arrival's room and the own 0x15 with the teleport flag.
/// Returns the menu the travel was chosen from.
pub(super) fn take_waypoint(seats: &mut [&mut Seat], who: usize, classes: &BTreeSet<u16>, dest: u8) -> Vec<u8> {
    let (waypoint, menu) = open_waypoint(seats, who, classes);
    let guid = seats[who].guid.unwrap();
    let from = seats[who].log.as_ref().unwrap().len();
    let travel = ClientMessage::Waypoint(c2s::Waypoint { waypoint_id: waypoint, area: u32::from(dest) });
    seats[who].send(&travel.encode());
    let what = format!("{}'s waypoint travel to {dest:#x}", seats[who].name);
    until(seats, &what, WORLD_BUDGET, |seats| {
        let log = &seats[who].log.as_ref().unwrap()[from..];
        let arrived = log.iter().any(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(room)) if room.area == dest));
        let moved = log.iter().any(|f| {
            matches!(ServerMessage::decode(f), Ok(ServerMessage::Reassign(r)) if r.unit_type == 0 && r.unit_id == guid && r.reassign == 1)
        });
        arrived && moved
    });
    menu
}

fn warps(seat: &Seat) -> usize {
    seat.samples.iter().filter(|sample| matches!(sample, Sample::Warp(_))).count()
}

/// Two players change acts (Warriv, cross-act waypoints) while the other stays, then meet in Lut
/// Gholein; a third joins in Act I and a fourth in Act II while both are there. Each sees the
/// others' 0x5B rows, but only the players of its own act as units. The returned saves carry the
/// act each character stands in and the waypoint Warriv enabled.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_players_change_acts_and_join_across_acts() {
    let data = data();
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = multiact::multiact_tables(data_path);
    let (alpha_save, beta_save) = multiact::multi_act_saves(&tables, &wp_ids);
    let (server, address) = open_host(&[]);
    let mut alpha = open_seat(address, true, MULTI_ALPHA.name, MULTI_ALPHA.class_id, &alpha_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut alpha]);
    let mut beta = open_seat(address, false, MULTI_BETA.name, MULTI_BETA.class_id, &beta_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut alpha, &mut beta]);
    for _ in 0..3 {
        exchange(&mut [&mut alpha, &mut beta]);
    }
    let mut fails = multiact::play_multi_act(&mut alpha, &mut beta, &wp_ids, &wp_classes);
    let (alpha_guid, beta_guid) = (alpha.guid.unwrap(), beta.guid.unwrap());

    // Gamma joins the Rogue Encampment while both others stand in Lut Gholein.
    let gamma_save = live_save(GAMMA, ALPHA_STATS, &[], &tables);
    let mut gamma = open_seat(address, false, GAMMA.name, GAMMA.class_id, &gamma_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut alpha, &mut beta, &mut gamma]);
    for _ in 0..6 {
        exchange(&mut [&mut alpha, &mut beta, &mut gamma]);
    }
    let gamma_guid = gamma.guid.unwrap();
    if !gamma.areas.contains(&ROGUE_ENCAMPMENT) || gamma.areas.contains(&LUT_GHOLEIN) {
        fails.push(format!("Gamma's areas: {:02x?}", gamma.areas));
    }
    for (seat, others) in [(&gamma, [alpha_guid, beta_guid]), (&alpha, [gamma_guid, beta_guid]), (&beta, [gamma_guid, alpha_guid])] {
        if !others.iter().all(|guid| seat.joined.contains_key(guid)) {
            fails.push(format!("{} lacks a 0x5B of {others:?}: {}", seat.name, seat.summary()));
        }
    }
    if gamma.player_creates.iter().any(|guid| [alpha_guid, beta_guid].contains(guid)) {
        fails.push(format!("Gamma in Act I got a 0x59 of a player in Act II: {:?}", gamma.player_creates));
    }
    if alpha.player_creates.contains(&gamma_guid) || beta.player_creates.contains(&gamma_guid) {
        fails.push("a player in Act II got Gamma's 0x59".into());
    }

    // Delta joins Lut Gholein from its save's act and meets both there.
    let mut delta_save = live_save(DELTA, ALPHA_STATS, &[], &tables);
    delta_save[SAVED_ACT] = 0x80 | 1;
    finalize_character_save(&mut delta_save);
    let mut delta = open_seat(address, false, DELTA.name, DELTA.class_id, &delta_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut alpha, &mut beta, &mut gamma, &mut delta]);
    let delta_guid = delta.guid.unwrap();
    until(&mut [&mut alpha, &mut beta, &mut gamma, &mut delta], "Delta and the Act II players see each other", WORLD_BUDGET, |seats| {
        let [alpha, beta, _, delta] = seats else { unreachable!() };
        delta.player_creates.contains(&beta_guid) && beta.player_creates.contains(&delta_guid) && alpha.player_creates.contains(&delta_guid)
    });
    for _ in 0..4 {
        exchange(&mut [&mut alpha, &mut beta, &mut gamma, &mut delta]);
    }
    if !delta.areas.contains(&LUT_GHOLEIN) || delta.areas.contains(&ROGUE_ENCAMPMENT) {
        fails.push(format!("Delta's areas: {:02x?}", delta.areas));
    }
    if ![alpha_guid, beta_guid, gamma_guid].iter().all(|guid| delta.joined.contains_key(guid)) || !gamma.joined.contains_key(&delta_guid) {
        fails.push(format!("0x5B rows around Delta: {} / {}", delta.summary(), gamma.summary()));
    }
    if gamma.player_creates.contains(&delta_guid) || delta.player_creates.contains(&gamma_guid) {
        fails.push("Gamma and Delta in different acts got each other's 0x59".into());
    }

    // The saves: the act each stands in, and Lut Gholein's waypoint from Warriv.
    let delta_left = open_leave(&mut delta);
    let gamma_left = open_leave(&mut gamma);
    let beta_left = open_leave(&mut beta);
    let alpha_left = open_leave(&mut alpha);
    stop(server, "tcpip acts");
    let lut = wp_ids[&LUT_GHOLEIN];
    for (name, save, act) in [("Alpha", &alpha_left, 1), ("Beta", &beta_left, 1), ("Gamma", &gamma_left, 0), ("Delta", &delta_left, 1)] {
        if save[SAVED_ACT] != 0x80 | act {
            fails.push(format!("{name}'s saved act byte {:#04x}, expected act {act}", save[SAVED_ACT]));
        }
    }
    for (name, save) in [("Alpha", &alpha_left), ("Beta", &beta_left)] {
        if !save_has_waypoint(save, lut) {
            fails.push(format!("{name}'s save lacks Lut Gholein's waypoint {lut}"));
        }
    }
    assert!(fails.is_empty(), "{} failures:\n{}", fails.len(), fails.join("\n"));
}

/// Waypoints and a party's town portal. A player new to the Rogue Encampment activates its
/// waypoint: its 0x63 lists only its own waypoints. The caster's 0x63 lists its own and takes it
/// to the Cold Plains; the encampment's players lose its unit. The caster opens a town portal
/// there: its party member enters through the encampment end, a player outside the party is
/// refused with the portal sound and stays. The saves keep the activated waypoint and lose the
/// used scroll.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_waypoints_and_a_party_town_portal() {
    let data = data();
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = waypoint_tables(data_path, &[ROGUE_ENCAMPMENT, COLD_PLAINS]);
    let (encampment, cold_plains) = (wp_ids[&ROGUE_ENCAMPMENT], wp_ids[&COLD_PLAINS]);
    let caster_save = with_waypoints(live_save(CASTER, ALPHA_STATS, &[belt_town_portal_scroll(0)], &tables), &[encampment, cold_plains]);
    let (server, address) = open_host(&[]);
    let mut caster = open_seat(address, true, CASTER.name, CASTER.class_id, &caster_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut caster]);
    let mut member = open_seat(address, false, MEMBER.name, MEMBER.class_id, &live_save(MEMBER, ALPHA_STATS, &[], &tables), EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut caster, &mut member]);
    let stranger_save = with_waypoints(live_save(STRANGER, ALPHA_STATS, &[], &tables), &[]);
    let mut stranger = open_seat(address, false, STRANGER.name, STRANGER.class_id, &stranger_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut caster, &mut member, &mut stranger]);
    for seat in [&mut caster, &mut member, &mut stranger] {
        seat.log = Some(Vec::new());
    }
    for _ in 0..3 {
        exchange(&mut [&mut caster, &mut member, &mut stranger]);
    }
    let (caster_guid, member_guid, stranger_guid) = (caster.guid.unwrap(), member.guid.unwrap(), stranger.guid.unwrap());
    let mut fails = Vec::new();
    let seats = &mut [&mut caster, &mut member, &mut stranger];
    const CAST: usize = 0;
    const MEMBER_SEAT: usize = 1;
    const STRANGER_SEAT: usize = 2;

    // The caster invites the member, who accepts: both get a party id other than none.
    seats[CAST].send(&pvp::party_command(6, member_guid));
    for _ in 0..4 {
        exchange(seats);
    }
    seats[MEMBER_SEAT].send(&pvp::party_command(8, caster_guid));
    until(seats, "the party's 0x8D", WORLD_BUDGET, |seats| {
        let in_party = |frame: &Vec<u8>, guid: u32| {
            frame.len() == 7 && frame[0] == 0x8D && frame[1..5] == guid.to_le_bytes() && frame[5..7] != [0xff, 0xff]
        };
        let log = seats[CAST].log.as_ref().unwrap();
        log.iter().any(|f| in_party(f, member_guid)) && log.iter().any(|f| in_party(f, caster_guid))
    });

    // The stranger activates the encampment's waypoint: its menu lists only its own waypoints.
    walk(seats, STRANGER_SEAT, &ENCAMPMENT_WAYPOINT_ROUTE);
    let (waypoint_id, stranger_menu) = open_waypoint(seats, STRANGER_SEAT, &wp_classes);
    if !menu_has_waypoint(&stranger_menu, encampment) || menu_has_waypoint(&stranger_menu, cold_plains) {
        fails.push(format!("the stranger's first 0x63: {stranger_menu:02x?}"));
    }

    // Closing the waypoint menu sends destination zero. Until then the stranger is busy
    // and cannot reach the portal's party check.
    seats[STRANGER_SEAT].send(&ClientMessage::Waypoint(c2s::Waypoint { waypoint_id, area: 0 }).encode());

    // The caster's menu lists both; it travels to the Cold Plains.
    walk(seats, CAST, &ENCAMPMENT_WAYPOINT_ROUTE);
    let caster_menu = take_waypoint(seats, CAST, &wp_classes, COLD_PLAINS);
    if !menu_has_waypoint(&caster_menu, encampment) || !menu_has_waypoint(&caster_menu, cold_plains) {
        fails.push(format!("the caster's 0x63: {caster_menu:02x?}"));
    }
    until(seats, "the encampment's 0x0A of the caster", WORLD_BUDGET, |seats| {
        seats[MEMBER_SEAT].players_removed.contains(&caster_guid) && seats[STRANGER_SEAT].players_removed.contains(&caster_guid)
    });
    for _ in 0..4 {
        exchange(seats);
    }

    // The caster reads its belt scroll in the Cold Plains: the field portal beside it, the town
    // portal in the encampment.
    let scroll = seats[CAST]
        .owned
        .iter()
        .find(|(_, (code, mode))| code == b"tsc " && *mode == ItemMode::InBelt)
        .map(|(&guid, _)| guid)
        .expect("the belt's Town Portal scroll");
    let cast_at = seats[CAST].position().unwrap();
    let known: BTreeSet<u32> = seats[MEMBER_SEAT].objects.keys().copied().collect();
    seats[CAST].send(&use_belt(scroll));
    let mut town_portal = None;
    until(seats, "the town portal in the encampment", PORTAL_BUDGET, |seats| {
        town_portal = seats[MEMBER_SEAT]
            .objects
            .iter()
            .find(|(guid, (class, at))| *class == TOWN_PORTAL && !known.contains(guid) && in_town(*at))
            .map(|(&guid, &(_, at))| (guid, at));
        town_portal.is_some()
    });
    let (town_portal, portal_at) = town_portal.unwrap();
    let field = seats[CAST].objects.iter().find(|(_, (class, at))| *class == TOWN_PORTAL && !in_town(*at)).map(|(_, &(_, at))| at);
    if !field.is_some_and(|at| distance(at, cast_at) <= 8) {
        fails.push(format!("the field portal beside the caster at {cast_at:?}: {field:?}"));
    }

    // The stranger is outside the party: the portal refuses it with the sound and it stays.
    let warps_before = warps(seats[STRANGER_SEAT]);
    let mut attempt = 0;
    until(seats, "the stranger's refusal", WORLD_BUDGET, |seats| {
        let stranger = &mut *seats[STRANGER_SEAT];
        if stranger.sounds.contains(&(stranger_guid, SOUND_PORTAL_REFUSED)) {
            return true;
        }
        if stranger.approach(portal_at, 3) && attempt % 10 == 0 {
            stranger.send(&interact_object(town_portal));
        }
        attempt += 1;
        false
    });
    for _ in 0..20 {
        exchange(seats);
    }
    if warps(seats[STRANGER_SEAT]) != warps_before || seats[STRANGER_SEAT].areas.contains(&COLD_PLAINS) {
        fails.push(format!("the refused stranger moved: {}", seats[STRANGER_SEAT].summary()));
    }

    // The member enters and arrives beside the field portal; the caster sees it come.
    let warps_before = warps(seats[MEMBER_SEAT]);
    let mut attempt = 0;
    until(seats, "the member's portal entry", WORLD_BUDGET, |seats| {
        let member = &mut *seats[MEMBER_SEAT];
        if warps(member) > warps_before {
            return true;
        }
        if member.approach(portal_at, 3) && attempt % 10 == 0 {
            member.send(&interact_object(town_portal));
        }
        attempt += 1;
        false
    });
    until(seats, "the caster's 0x59 of the member", WORLD_BUDGET, |seats| seats[CAST].player_creates.contains(&member_guid));
    let Some(Sample::Warp(arrival)) = seats[MEMBER_SEAT].samples.iter().rev().find(|sample| matches!(sample, Sample::Warp(_))).copied() else {
        unreachable!()
    };
    if in_town(arrival) || !seats[MEMBER_SEAT].areas.contains(&COLD_PLAINS) || !field.is_some_and(|at| distance(at, arrival) <= 8) {
        fails.push(format!("the member's arrival {arrival:?} beside the field portal {field:?}: {}", seats[MEMBER_SEAT].summary()));
    }

    let stranger_left = open_leave(&mut stranger);
    let member_left = open_leave(&mut member);
    let caster_left = open_leave(&mut caster);
    stop(server, "tcpip waypoints");
    if !save_has_waypoint(&stranger_left, encampment) || save_has_waypoint(&stranger_left, cold_plains) {
        fails.push("the stranger's save lacks the activated waypoint".into());
    }
    if save_has_waypoint(&member_left, cold_plains) {
        fails.push("the member's save has the Cold Plains waypoint it never touched".into());
    }
    if item_codes(&caster_left, &tables).contains(b"tsc ") {
        fails.push("the caster's save keeps the read scroll".into());
    }
    assert!(fails.is_empty(), "{} failures:\n{}", fails.len(), fails.join("\n"));
}
