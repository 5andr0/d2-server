//! Missile and movement ordering through complete area frames.

use super::*;
use crate::path::{CollisionMap, PathEnv};

fn game() -> Game {
    let mut game = Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    crate::egress::frame::place_player(&mut game, 0, 0, vec![0]);
    game
}

fn frame(area: &mut Area, game: &mut Game, mut walk: impl FnMut(&mut Area, &mut Game)) {
    area.game_loop_with_inits(
        game,
        &mut |_, _| Ok(()),
        &mut |_, _, _, _| {},
        &mut |area, game| {
            walk(area, game);
            Ok(Vec::new())
        },
        &mut |_, _| {},
        &mut |_, _| {},
        &mut |_, _| Ok(()),
        &mut |_, _, _| Ok(()),
        &mut |_, _, _| Ok(()),
        &mut |_, _, _, _| Vec::new(),
        &mut Area::retry_interact,
    ).unwrap();
}

/// Run east one cell per frame. The arrow travels on a parallel line in the field.
fn runner(town_x: i32) -> (Area, Game, DynamicPath, u32) {
    let game = game();
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(80, 80, town_x - 80, 40, false));
    map.add_room(RoomGrid::new(town_x, 80, 130 - town_x, 40, true));
    map.adjacent = vec![vec![0, 1], vec![1, 0]];
    let mut rules = monster_rules(1, [8; 3]);
    rules.states = installed_states().clone();
    let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &[], Default::default(), map);
    area.st.combat.rules = Some(shared().rules.clone());
    let args = skill_sor::missile_args(missile::ARROW as i32, 0, 1, Some((90, 95)), (120, 95));
    let arrow = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
    let mut path = DynamicPath::new_player(100, 100, Some(0), 2);
    path.set_sp1(115, 100);
    let mut env = PathEnv { map: area.map_mut(), target: None, owner_collision_removable: true, can_be_in_town: true, seed: None };
    assert_ne!(path.calculate_path(&mut env, false), 0);
    path.set_velocities(0x1000);
    area.st.units[0].mode = pmode::RUN;
    (area, game, path, arrow)
}

fn run_frame(area: &mut Area, game: &mut Game, path: &mut DynamicPath) {
    frame(area, game, |area, game| {
        let mut env = PathEnv { map: area.map_mut(), target: None, owner_collision_removable: true, can_be_in_town: true, seed: None };
        assert!(path.advance_unit_along_path(&mut env, 0x400));
        let [x, y] = path.subtile().map(u32::from);
        game.clients[0].unit.as_mut().unwrap().position = (x, y);
        game.clients[0].unit_room = path.room.map(|room| room as u32);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn flight_transfer_reaches_the_client_before_the_walk_phase() {
    use d2_gs::d2gs_messages::ServerMessage;

    let mut game = Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    game.clients[0].unit.as_mut().unwrap().position = (110, 110);
    crate::egress::frame::place_player(&mut game, 0, 1, vec![1]);
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(90, 90, 16, 40, false));
    map.add_room(RoomGrid::new(106, 90, 24, 40, false));
    map.adjacent = vec![vec![0, 1], vec![1, 0]];
    let mut area = Area::with_map(monster_rules(1, [8; 3]), vec![], &game, &[archer_spec()], &[], Default::default(), map);
    area.st.combat.rules = Some(shared().rules.clone());
    let args = skill_sor::missile_args(300, 0, 1, Some((104, 100)), (120, 100));
    let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
    let local = skill_sor::missile_args(300, 0, 1, Some((104, 101)), (105, 101));
    let unarmed = area.with_ctx(|ctx| ctx.creating_missile(0, &local)).unwrap();
    let local_link = area.st.combat.flights[&unarmed].room_link;
    let mut assignments = Vec::new();
    for _ in 0..5 {
        frame(&mut area, &mut game, |area, game| {
            for bytes in amazon_summons::take_packets(game, 0) {
                if let Ok(ServerMessage::Missile(packet)) = ServerMessage::decode(&bytes) {
                    let flight = &area.st.combat.flights[&guid];
                    assert_eq!((flight.room, flight.remaining), (Some(1), 46));
                    assignments.push((game.frame, packet.missile, packet.x, packet.y, packet.first_x, packet.first_y, packet.current_frame));
                }
            }
        });
    }
    assert_eq!(assignments, [(4, 300, 106, 100, 120, 100, 47)]);
    let flight = &area.st.combat.flights[&unarmed];
    assert_eq!(cell(flight.fixed), (106, 101));
    assert_eq!((flight.room, flight.room_link), (Some(0), local_link));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn owner_crossing_into_town_stops_the_arrow_on_the_following_frame() {
    let (mut area, mut game, mut path, arrow) = runner(101);
    // A client-side vitals edit must survive the missile pass and regenerate once.
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.hitpoints = 2 << 8;
    vitals.hpregen = 16;
    run_frame(&mut area, &mut game, &mut path);
    let player = &area.st.units[0];
    assert_eq!((player.pos, player.room), ((101, 100), Some(1)));
    assert_eq!(player.stat(stat::HITPOINTS), (2 << 8) + 16);
    let flight = &area.st.combat.flights[&arrow];
    assert_eq!((cell(flight.fixed), flight.remaining), ((91, 95), flight.total - 1));
    run_frame(&mut area, &mut game, &mut path);
    assert_eq!(game.clients[0].unit.unwrap().hitpoints, (2 << 8) + 32);
    assert!(!area.st.combat.flights.contains_key(&arrow));
    assert!(area.st.combat.events.contains(&MissileEvent::Retire {
        frame: 2, guid: arrow, cell: (91, 95), why: Retire::Town,
    }));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blaze_at_the_previous_cell_first_ticks_on_the_next_frame() {
    let (mut area, mut game, mut path, _) = runner(110);
    area.st.combat.skill_levels.insert(0, [(46, 1)].into());
    area.with_ctx(|ctx| ctx.sorc_do(0, 46, 1));
    let blaze = shared().rules.skills[46].srvmissile[1] as usize;
    run_frame(&mut area, &mut game, &mut path);
    assert_eq!(launches_of(&area, blaze), 0);
    run_frame(&mut area, &mut game, &mut path);
    assert_eq!(launches_of(&area, blaze), 1);
    let guid = flights_of(&area, blaze)[0];
    let trail = &area.st.combat.flights[&guid];
    assert_eq!((cell(trail.fixed), trail.remaining), ((101, 100), trail.total));
    run_frame(&mut area, &mut game, &mut path);
    let trail = &area.st.combat.flights[&guid];
    assert_eq!(trail.remaining, trail.total - 1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn lethal_arrow_interrupts_an_item_run_before_the_first_step() {
    let (mut area, _) = inventory_moves::loot_area(&[]);
    let mut game = game();
    // Keep the shooter in the room where this game places the runner.
    area.st.units[1].room = game.clients[0].room;
    let loot = area.st.loot.as_mut().unwrap();
    let item = loot.place(&mut area.st.map, *b"hp1 ", (90, 100), 0, true, None).unwrap();
    assert!(area.interact_and_walk(&mut game, 0, u32::from(crate::item::pickup::UNIT_ITEM), item, true).1);
    assert_eq!(area.st.units[0].mode, pmode::RUN);

    // The monster fires west into the eastern edge of the starting footprint.
    // Fix the damage and bypass the attack roll to isolate the interruption.
    let row = &mut area.st.combat.rules.as_mut().unwrap().missiles[missile::ARROW];
    row.to_hit = false;
    row.size = 1;
    let args = MissileArgs { activate: Some(0), ..skill_sor::missile_args(missile::ARROW as i32, 0, 1, None, (90, 100)) };
    let arrow = area.with_ctx(|ctx| ctx.creating_missile(1, &args)).unwrap();
    let flight = area.st.combat.flights.get_mut(&arrow).unwrap();
    flight.stats.insert(cstat::MINDAMAGE, 20 << 8);
    flight.stats.insert(cstat::MAXDAMAGE, 20 << 8);

    frame(&mut area, &mut game, |area, game| {
        assert!(game.clients[0].unit.unwrap().dead);
        assert!(area.st.combat.direct.is_empty());
        assert!(amazon_summons::take_packets(game, 0).iter().any(|p| p.starts_with(&[0x5A, 6])));
        game.clients[0].unit.as_mut().unwrap().mana = 1 << 8;
        area.sync_players_in(game);
    });
    let vitals = game.clients[0].unit.unwrap();
    assert!(vitals.dead);
    assert_eq!((vitals.position, vitals.hitpoints, vitals.mana), ((100, 100), 0, 1 << 8));
    assert!(!area.st.pending_interacts.contains_key(&0));
}
