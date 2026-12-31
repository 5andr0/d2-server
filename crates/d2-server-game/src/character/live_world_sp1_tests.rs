//! Vitals packets 0x95 and 0x96 encode each velocity byte as the low byte of position minus the low
//! byte of the path target (SP1), wrapping at 256. The target starts at zero. Movement, repathing
//! and casting can change it. Relocation and act travel preserve it.

use crate::egress::{
    queue::PacketQueue,
    vitals::{self, PlayerBasics, PlayerVitals},
};

/// Prime unchanged vitals so only stamina differs and the update uses the compact 0x96 layout.
/// Stamina is in whole points.
fn small_vitals(stamina: i32, at: (u32, u32), sp1: Option<(u32, u32)>) -> Vec<u8> {
    let unit = PlayerVitals {
        hitpoints: 400 << 8,
        max_life: 400 << 8,
        mana: 15 << 8,
        max_mana: 15 << 8,
        stamina: stamina << 8,
        max_stamina: 90 << 8,
        position: at,
        path_sp1: sp1,
        ..PlayerVitals::default()
    };
    let mut basics = PlayerBasics { health: 400, mana: 15, stamina: (stamina + 1) as u16, ..PlayerBasics::default() };
    let mut queue = PacketQueue::new();
    assert!(vitals::life_mana_stamina_location_update(Some(&mut basics), &unit, 0, true, &mut queue));
    let chain = queue.chain();
    assert_eq!(chain.len(), 1, "one node");
    chain[0].clone()
}

include!("../../../../tests/support/live_world_route.rs");

/// Start an ordinary coordinate walk on the live area's collision map.
pub(crate) fn owner_walk(
    area: &mut super::Area,
    game: &mut super::Game,
    target: [u16; 2],
) -> crate::path::DynamicPath {
    let (moving, path) = try_owner_walk(area, game, target);
    assert!(moving);
    path
}

pub(crate) fn try_owner_walk(
    area: &mut super::Area,
    game: &mut super::Game,
    target: [u16; 2],
) -> (bool, crate::path::DynamicPath) {
    let (x, y) = game.clients[0].unit.unwrap().position;
    let room = area.map().room_at(x as i32, y as i32);
    let mut walker = super::Walker {
        path: crate::path::DynamicPath::new_player(x as u16, y as u16, room, super::PLAYER_SIZE),
        moving: None,
        motion_link: 0,
        target: None,
        entity_target: None,
        warp_target: None,
        do_update: false,
        room_link: 0,
        strength: 30,
        dexterity: 20,
    };
    let moving = super::start_move(&mut walker, area, game, 0, super::pmode::WALK, target, None);
    (moving, walker.path)
}

fn hex(text: &str) -> Vec<u8> {
    text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap()).collect()
}

#[test]
fn walker_reference_running_vitals_subtract_the_path_target() {
    // Run from X 0x11f8 toward (0x1200, 0x1223).
    assert_eq!(small_vitals(88, (0x11fd, 0x1223), Some((0x1200, 0x1223))), hex("96 58 80 fe 88 11 89 7e 00"));
    // Advance the target to (0x1208, 0x1223).
    assert_eq!(small_vitals(87, (0x1203, 0x1223), Some((0x1208, 0x1223))), hex("96 57 80 01 89 11 89 7d 00"));
}

#[test]
fn walker_reference_arrival_vitals_carry_zero_velocity() {
    // Standing on the target gives zero velocity.
    assert_eq!(small_vitals(90, (0x1181, 0x1214), Some((0x1181, 0x1214))), hex("96 5a 80 c0 08 0a 09 00 00"));
    assert_eq!(small_vitals(85, (0x1208, 0x1223), Some((0x1208, 0x1223))), hex("96 55 00 04 89 11 09 00 00"));
}

#[test]
fn join_vitals_before_any_walk_carry_the_position_low_bytes() {
    // A new path has target (0, 0).
    assert_eq!(small_vitals(90, (0x1179, 0x1214), Some((0, 0))), hex("96 5a 80 bc 08 0a 89 3c 0a"));
}

#[test]
fn stairs_reference_landing_vitals_subtract_the_exit_walk_target() {
    // The exit walk adds (3, 5) to the landing (0x1d71, 0x1414), giving velocity bytes (253, 251).
    let reference = hex("96 20 83 b8 0e 0a 8a fe 7d");
    assert_eq!(small_vitals(800, (0x1d71, 0x1414), Some((0x1d74, 0x1419))), reference);
}

/// Check the initial path target and its persistence across relocation.
#[test]
fn the_player_path_target_starts_at_zero_and_relocation_keeps_it() {
    use crate::path::{CollisionMap, DynamicPath};

    let mut path = DynamicPath::new_player(100, 100, Some(0), super::PLAYER_SIZE);
    assert_eq!(path.target, [0, 0], "AllocDynamicPath");
    path.set_sp1(108, 104);
    assert_eq!(path.target, [108, 104], "SetSP1");
    let mut map = CollisionMap::default();
    let _ = path.move_unit_to_position(&mut map, Some(0), [140, 150]);
    assert_eq!(path.target, [108, 104], "PathMoveUnitToPosition keeps nTargetX/Y");
}

/// The live world mirrors the walker's path target into the vitals unit on the walk start, every
/// path step, a same-act warp and a re-anchor after an area move.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_mirrors_the_path_target_into_the_vitals_sp1() {
    use std::collections::BTreeMap;

    use crate::{
        egress::frame::{Client, STATE_IN_GAME},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let client = Client {
        guid: 1,
        unit: Some(PlayerVitals { hitpoints: 400 << 8, max_life: 400 << 8, path_sp1: Some((0, 0)), ..PlayerVitals::default() }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    let player = LivePlayer {
        native_items: None,
        client: client.clone(),
        strength: 30,
        dexterity: 20,
        vitality: 25,
        energy: 10,
        armor_class: 5,
        stat_points: 0,
        new_skills: 0,
        gold_bank: 0,
        saved_stats: Vec::new(),
        spoken: 0,
        intro2: 0,
        items: None,
        gold: 0,
        expansion: true,
        difficulty: 0,
        ladder: false,
        quest_record: [0; 48],
        hireling: None,
        act: 0,
        skills: Vec::new(),
        golem: None,
        hands: None,
        hotkeys: None,
        hireling_items: Vec::new(),
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    let sp1 = |world: &LiveWorld| world.game.clients[0].unit.unwrap().path_sp1;
    assert_eq!(sp1(&world), Some((0, 0)), "AllocDynamicPath");

    let mut frame = 1;
    // Walking and running set SP1 before the first step. Vitals track the target on every step.
    for (opcode, target) in [(0x01_u8, LIVE_ROUTE[0]), (0x03, LIVE_ROUTE[3])] {
        let mut order = vec![opcode];
        order.extend_from_slice(&target[0].to_le_bytes());
        order.extend_from_slice(&target[1].to_le_bytes());
        world.apply(peer, &order);
        let expected = Some((u32::from(target[0]), u32::from(target[1])));
        assert_eq!(sp1(&world), expected, "SetSP1 at the walk start of {opcode:#04x}");
        let mut steps = 0;
        for _ in 0..250 {
            world.frame(frame, BTreeMap::new()).unwrap();
            world.flush(peer, false);
            frame += 1;
            steps += 1;
            assert_eq!(sp1(&world), expected, "path step {steps} of {opcode:#04x}");
            let walker = &world.slots[0].as_ref().unwrap().walker;
            assert_eq!(walker.path.flags & crate::path::FLAG_ROOM_CHANGED, 0, "room update pending after step {steps}");
            if walker.moving.is_none() {
                break;
            }
        }
        // Wandering NPCs can block the destination through collision mask 0x1c09. Their positions
        // depend on earlier game draws. Check SP1 at every step whether or not the player reaches
        // the goal.
        let stop = world.slots[0].as_ref().unwrap().walker.path.subtile();
        if stop != target {
            let near = |unit: &&crate::monster::live::Unit| {
                unit.client.is_none() && (unit.pos.0 - i32::from(stop[0])).abs() <= 2 && (unit.pos.1 - i32::from(stop[1])).abs() <= 2
            };
            let blocker = world.area.st.units.iter().find(near).map(|unit| (unit.class_id, unit.pos));
            let cells: Vec<String> = (-2..=2i32)
                .map(|dy| {
                    (-2..=2i32)
                        .map(|dx| format!("{:04x}", world.area.map().cell_at(i32::from(stop[0]) + dx, i32::from(stop[1]) + dy).unwrap_or(0xffff)))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect();
            eprintln!("{opcode:#04x} stopped at {stop:?} short of {target:?} beside {blocker:?}; cells {cells:?}");
            assert!(blocker.is_some(), "{opcode:#04x} stopped at {stop:?} short of {target:?} with no unit beside it; cells {cells:?}");
        }
    }
    let last = Some((u32::from(LIVE_ROUTE[3][0]), u32::from(LIVE_ROUTE[3][1])));

    // An area move (knockback, teleport) re-anchors the walker without a new target.
    let moved = LIVE_ROUTE[1];
    world.game.clients[0].unit.as_mut().unwrap().position = (u32::from(moved[0]), u32::from(moved[1]));
    world.frame(frame, BTreeMap::new()).unwrap();
    world.flush(peer, false);
    frame += 1;
    let walker = &world.slots[0].as_ref().unwrap().walker;
    assert_eq!(walker.path.subtile(), moved, "re-anchored");
    assert_eq!(walker.path.target, LIVE_ROUTE[3], "the re-anchored path keeps nTargetX/Y");
    assert_eq!(sp1(&world), last);

    // Returning to town in the same act preserves the path target.
    world.warp_to_start(0).unwrap();
    let unit = world.game.clients[0].unit.unwrap();
    assert_eq!(unit.position, (u32::from(LIVE_TOWN_START[0]), u32::from(LIVE_TOWN_START[1])), "warped");
    assert_eq!(unit.path_sp1, last, "the warp keeps SP1");
    assert_eq!(world.slots[0].as_ref().unwrap().walker.path.target, LIVE_ROUTE[3]);
    world.frame(frame, BTreeMap::new()).unwrap();
    world.flush(peer, false);
    assert_eq!(sp1(&world), last, "an idle frame keeps SP1");
}
