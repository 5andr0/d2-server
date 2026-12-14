//! Collision at death, body placement, resurrection and successful pickup.

use super::*;
use crate::item::{ground::Loot, pickup::Status};
use crate::monster::live_tests::fixture_rules;
use crate::path::{COLLIDE_MONSTER, COLLIDE_PLAYER, COLLIDE_UNIT_RELATED, CollisionMap, PATTERN_SMALL_UNIT};

const PLAYER: u16 = COLLIDE_PLAYER;
const CENTER: u16 = PLAYER | COLLIDE_UNIT_RELATED;
const DEAD: u16 = 0x8000;

fn admitted() -> (Area, Game) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(1);
    let game = Game { clients: vec![client], ..Default::default() };
    // Both acts have the same coordinates. Position alone selects the wrong grid.
    let map = CollisionMap {
        rooms: vec![RoomGrid::new(90, 90, 24, 24, false); 2],
        room_acts: vec![0, 1],
        ..Default::default()
    };
    let mut area = Area::with_map(fixture_rules(), vec![], &game, &[], &[], Default::default(), map);
    area.add_player(&game, &archer_spec(), &[]);
    area.st.combat.rules = Some(CombatRules::default());
    (area, game)
}

fn cells(area: &Area, x: i32, y: i32) -> [[u16; 3]; 3] {
    assert!(area.map().rooms[0].cells.iter().all(|&mask| mask == 0));
    [-1, 0, 1].map(|dy| [-1, 0, 1].map(|dx| area.map().cell(Some(1), x + dx, y + dy).unwrap()))
}

#[test]
fn stationary_death_replaces_the_admitted_cross_at_both_mode_changes() {
    let (mut area, _) = admitted();
    assert!(area.st.units[0].path.dynamic.is_none());
    assert_eq!(cells(&area, 100, 100), [[0, PLAYER, 0], [PLAYER, CENTER, PLAYER], [0, PLAYER, 0]]);
    // The west arm overlaps another player. Presence belongs to the center only.
    area.map_mut().add_type(Some(1), 99, 100, PATTERN_SMALL_UNIT, PLAYER);
    area.map_mut().add_vector(Some(1), 100, 100, 3, 3, COLLIDE_MONSTER);
    let d = DEAD | COLLIDE_MONSTER;
    let expected = [[d | PLAYER, d, d], [d | COLLIDE_UNIT_RELATED, d, d], [d | PLAYER, d, d]];
    area.with_ctx(|ctx| ctx.player_death(0, None));
    assert_eq!(area.st.units[0].mode, pmode::DEATH);
    assert!(area.st.combat.corpses.is_empty());
    assert_eq!(cells(&area, 100, 100), expected);
    assert!(area.with_ctx(|ctx| ctx.player_combat_end_anim(0)));
    assert_eq!(area.st.units[0].mode, pmode::DEAD);
    assert_eq!(area.st.combat.corpses.len(), 1);
    assert_eq!(cells(&area, 100, 100), expected);
    assert_eq!(area.map().cell(Some(1), 98, 100), Some(PLAYER));
}

fn body_party() -> (Area, Game) {
    use crate::monster::live::ai_view::LiveRoom;

    let mut game = Game { clients: vec![archer_client(3, 0).client, observer_client(3).client], ..Default::default() };
    for client in &mut game.clients {
        client.room = Some(1);
    }
    let mut rules = fixture_rules();
    rules.expansion = false;
    let mut area = Area::new(rules, &game, &[archer_spec(), observer_spec()], &[]);
    let room = |id, level| LiveRoom {
        rect: [80, 80, 80, 40], near: vec![id], seed: Seed::from_words(id, 0), town: false, los_draw: false, level, populated: true,
    };
    area.set_rooms([(1, room(1, 5)), (2, room(2, 6))]);
    area.st.combat.rules = Some(CombatRules::default());
    area.st.combat.party_order = Some(vec![(3, vec![OBSERVER_GUID, ARCHER_GUID])]);
    let data = LootData::new(ItemTables::synthetic(vec![], vec![], vec![]));
    let mut loot = Loot::new(std::sync::Arc::new(data), 1);
    loot.inventory(0);
    loot.inventory(1);
    area.st.loot = Some(loot);
    area.sync_players_in(&game);
    (area, game)
}

fn poll(area: &mut Area, through: u32) -> Vec<(u32, usize, u8, i32, u16, u16)> {
    use crate::unit_timers::TimerFamily;
    use d2_gs::d2gs_messages::ServerMessage;

    let mut reports = Vec::new();
    while area.st.frame < through {
        area.st.frame += 1;
        area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
        for (client, packet) in std::mem::take(&mut area.st.combat.direct) {
            if let Ok(ServerMessage::AllyPartyInfo(info)) = ServerMessage::decode(&packet) {
                reports.push((area.st.frame, client, info.is_player, info.unit_id, info.life_percent, info.area));
            }
        }
    }
    reports
}

fn restore_body(area: &mut Area, game: &mut Game, guid: u32, x: i32) {
    area.st.loot.as_mut().unwrap().load_corpse_items(1, 4, guid, &[], b"JM\0\0", false).unwrap();
    game.clients[1].corpses.push(guid);
    area.place_loaded_body(1, guid, (x, 104), Some(1));
}

#[test]
fn saved_bodies_poll_independently_until_pickup_and_departure() {
    let (mut area, mut game) = body_party();
    assert!(poll(&mut area, 7).is_empty());
    restore_body(&mut area, &mut game, 3, 98);
    assert!(poll(&mut area, 17).is_empty());
    restore_body(&mut area, &mut game, 4, 100);

    // Both players see only the other member on their ordinary poll.
    let mut ordinary = poll(&mut area, 256);
    ordinary.sort_unstable();
    assert_eq!(ordinary, [(250, 0, 1, 2, 100, 5), (250, 1, 1, 1, 100, 5)]);
    assert_eq!(poll(&mut area, 257), [(257, 1, 1, 2, 100, 5)]);
    game.clients[1].unit.as_mut().unwrap().hitpoints = 3 << 8;
    area.sync_players_in(&game);
    assert_eq!(poll(&mut area, 267), [(267, 1, 1, 2, 75, 5)]);

    game.clients[1].unit.as_mut().unwrap().hitpoints = 2 << 8;
    area.sync_players_in(&game);
    assert_eq!(poll(&mut area, 280), [(280, 0, 1, 2, 50, 5)]);
    assert_eq!(poll(&mut area, 287), [(287, 1, 1, 2, 50, 5)]);
    assert_eq!(area.interact(&mut game, 1, UNIT_PLAYER, 3, false), Some(Status::Ok));
    game.clients[1].unit.as_mut().unwrap().hitpoints = 1 << 8;
    area.sync_players_in(&game);
    assert_eq!(poll(&mut area, 297), [(297, 1, 1, 2, 25, 5)]);

    // The retrieved body would consume the change at 317, ahead of the survivor.
    game.clients[1].unit.as_mut().unwrap().hitpoints = 4 << 8;
    area.sync_players_in(&game);
    assert_eq!(poll(&mut area, 327), [(310, 0, 1, 2, 100, 5), (327, 1, 1, 2, 100, 5)]);
    game.clients[0].unit.as_mut().unwrap().hitpoints = 2 << 8;
    area.sync_players_in(&game);
    area.remove_player(1);
    assert!(area.st.combat.corpses.is_empty());
    assert!(poll(&mut area, 387).is_empty());
}

#[test]
fn retained_body_keeps_both_party_polls_after_reactivation_until_pickup() {
    let (mut area, mut game) = body_party();
    assert!(poll(&mut area, 7).is_empty());
    restore_body(&mut area, &mut game, 3, 98);
    assert!(poll(&mut area, 12).is_empty());
    area.save_inactive_items(1, 12);
    assert_eq!(area.st.combat.corpses[0].room_link, 0);
    assert!(poll(&mut area, 17).is_empty());
    area.restore_inactive_items(1, 17);
    assert_ne!(area.st.combat.corpses[0].room_link, 0);
    assert!(poll(&mut area, 22).is_empty());
    area.restore_inactive_items(1, 22);

    // Ordinary polls report the other player. Only the body reports its owner to itself.
    let mut ordinary = poll(&mut area, 256);
    ordinary.sort_unstable();
    assert_eq!(ordinary, [(250, 0, 1, 2, 100, 5), (250, 1, 1, 1, 100, 5)]);
    assert_eq!(poll(&mut area, 257), [(257, 1, 1, 2, 100, 5)]);
    game.clients[1].unit.as_mut().unwrap().hitpoints = 3 << 8;
    area.sync_players_in(&game);
    assert_eq!(poll(&mut area, 267), [(267, 1, 1, 2, 75, 5)]);

    // A spurious placement at 22 would consume this change at 272, before the original rearm.
    game.clients[1].unit.as_mut().unwrap().hitpoints = 2 << 8;
    area.sync_players_in(&game);
    assert_eq!(poll(&mut area, 287), [(280, 0, 1, 2, 50, 5), (287, 1, 1, 2, 50, 5)]);
    game.clients[1].unit.as_mut().unwrap().hitpoints = 1 << 8;
    area.sync_players_in(&game);
    assert_eq!(poll(&mut area, 297), [(297, 1, 1, 2, 25, 5)]);

    assert_eq!(area.interact(&mut game, 1, UNIT_PLAYER, 3, false), Some(Status::Ok));
    assert!(area.st.combat.corpses.is_empty());
    game.clients[1].unit.as_mut().unwrap().hitpoints = 4 << 8;
    area.sync_players_in(&game);
    // Neither body poll (317 or 327) should report the recovery.
    assert_eq!(poll(&mut area, 327), [(310, 0, 1, 2, 100, 5)]);
}

#[test]
fn saved_body_rearms_when_first_poll_finds_no_party() {
    let (mut area, mut game) = body_party();
    for client in &mut game.clients {
        client.party_id = crate::egress::frame::NO_PARTY;
    }
    area.st.combat.party_order = Some(vec![]);
    area.sync_players_in(&game);
    assert!(poll(&mut area, 7).is_empty());
    restore_body(&mut area, &mut game, 3, 98);
    assert!(poll(&mut area, 257).is_empty());

    for client in &mut game.clients {
        client.party_id = 3;
    }
    area.st.combat.party_order = Some(vec![(3, vec![OBSERVER_GUID, ARCHER_GUID])]);
    area.sync_players_in(&game);
    let mut ordinary = poll(&mut area, 286);
    ordinary.sort_unstable();
    assert_eq!(ordinary, [(280, 0, 1, 2, 100, 5), (280, 1, 1, 1, 100, 5)]);
    assert_eq!(poll(&mut area, 287), [(287, 1, 1, 2, 100, 5)]);
}

#[test]
fn fresh_body_polls_the_owners_party_until_pickup() {
    let (mut area, mut game) = body_party();

    // Offset the body's placement from both controlled players' polls.
    assert!(poll(&mut area, 17).is_empty());
    area.with_ctx(|ctx| ctx.player_death(1, None));
    assert_eq!(area.st.units[1].mode, pmode::DEATH);
    assert!(area.with_ctx(|ctx| ctx.player_combat_end_anim(1)));
    area.sync_players_out(&mut game);
    assert_eq!(area.st.units[1].mode, pmode::DEAD);
    assert_eq!(game.clients[1].corpses, [3]);
    let mut ordinary = poll(&mut area, 266);
    ordinary.sort_unstable();
    assert_eq!(ordinary, [(250, 0, 1, 2, 0, 5), (250, 1, 1, 1, 100, 5)]);
    // The owner already knows the archer's life. Only the self report is new.
    assert_eq!(poll(&mut area, 267), [(267, 1, 1, 2, 0, 5)]);
    assert!(poll(&mut area, 310).is_empty());

    // The body stays behind while its owner changes level and loses half their life.
    assert!(area.resurrect(&mut game, 1, 1));
    area.relocate_player_to_room(1, 105, 104, Some(2));
    game.clients[1].room = Some(2);
    game.clients[1].unit.as_mut().unwrap().position = (105, 104);
    game.clients[1].unit.as_mut().unwrap().hitpoints = 2 << 8;
    game.clients[0].unit.as_mut().unwrap().hitpoints = 3 << 8;
    area.sync_players_in(&game);
    // Both changes reach the owner on the body poll. The normal poll shares its cache.
    assert_eq!(poll(&mut area, 339), [(327, 1, 1, 2, 50, 6), (327, 1, 1, 1, 75, 5)]);
    assert_eq!(poll(&mut area, 340), [(340, 0, 1, 2, 50, 6)]);

    area.relocate_player_to_room(1, 101, 104, Some(1));
    game.clients[1].room = Some(1);
    game.clients[1].unit.as_mut().unwrap().position = (101, 104);
    assert_eq!(area.interact(&mut game, 1, UNIT_PLAYER, 3, false), Some(Status::Ok));
    assert!(area.st.combat.corpses.is_empty());
    // The return to level 5 would trigger another self report at 357.
    assert!(poll(&mut area, 369).is_empty());
    assert_eq!(poll(&mut area, 370), [(370, 0, 1, 2, 50, 5)]);
}

#[test]
fn moving_death_snaps_the_path_and_the_fresh_body_adds_a_player_cross() {
    let (mut area, _) = admitted();
    let mut path = DynamicPath::new_player(100, 100, Some(1), 2);
    let snapped = path.fixed;
    path.fixed[0] += 0x2000;
    path.fixed[1] -= 0x3000;
    area.st.units[0].path.dynamic = Some(Box::new(path));
    area.with_ctx(|ctx| ctx.player_death(0, None));
    let path = area.st.units[0].path.dynamic.as_ref().unwrap();
    assert_eq!(path.fixed, snapped);
    assert_eq!((path.collision_pattern, path.collision_flag), (PATTERN_SMALL_UNIT, PLAYER));
    assert_eq!(cells(&area, 100, 100), [[DEAD; 3]; 3]);
    // Inspect the body independently, before the owner's final collision change.
    area.with_ctx(|ctx| ctx.create_dead_body(0));
    let p = DEAD | PLAYER;
    assert_eq!(cells(&area, 100, 100), [[DEAD, p, DEAD], [p, DEAD | CENTER, p], [DEAD, p, DEAD]]);
    area.with_ctx(|ctx| ctx.set_player_death_collision(0));
    assert_eq!(cells(&area, 100, 100), [[DEAD; 3]; 3]);
}

#[test]
fn restored_body_lands_without_changing_collision() {
    let (mut area, _) = admitted();
    area.map_mut().add_vector(Some(1), 105, 100, 1, 1, COLLIDE_MONSTER);
    let before = area.map().clone();
    area.place_loaded_body(0, 2, (105, 100), Some(1));
    area.place_loaded_body(0, 3, (100, 100), None);
    assert_eq!(area.st.combat.corpses[0].room, Some(1));
    assert_eq!(*area.map(), before);
}

#[test]
fn inactive_body_rebuilds_the_player_cross_only_when_its_room_returns() {
    let (mut area, game) = admitted();
    area.player_death(0);
    area.save_inactive_items(1, game.frame);
    // The old grid, including the owner's death mask, was freed with the room.
    area.map_mut().rooms[1].cells.fill(0);
    area.restore_inactive_items(0, game.frame);
    assert_eq!(cells(&area, 100, 100), [[0; 3]; 3]);
    area.restore_inactive_items(1, game.frame);
    assert_eq!(cells(&area, 100, 100), [[0, PLAYER, 0], [PLAYER, CENTER, PLAYER], [0, PLAYER, 0]]);
}

#[test]
fn owner_departure_unlinks_the_body_cross_without_a_pickup_vector() {
    let (mut area, _) = admitted();
    area.place_loaded_body(0, 2, (105, 100), Some(1));
    // Another unit has overlapped the body since it was loaded.
    area.map_mut().add_vector(Some(1), 105, 100, 3, 3, CENTER | DEAD | COLLIDE_MONSTER);
    area.remove_player(0);
    assert!(area.st.combat.corpses.is_empty());
    let c = DEAD | COLLIDE_MONSTER;
    let arm = c | COLLIDE_UNIT_RELATED;
    let corner = c | CENTER;
    assert_eq!(cells(&area, 105, 100), [[corner, arm, corner], [arm, c, arm], [corner, arm, corner]]);
}

#[test]
fn resurrection_and_body_pickup_leave_the_death_mask_and_clear_only_player_footprints() {
    for loaded in [false, true] {
        let (mut area, mut game) = admitted();
        let data = LootData::new(ItemTables::synthetic(vec![], vec![], vec![]));
        let mut loot = Loot::new(std::sync::Arc::new(data), 1);
        if loaded {
            loot.load_corpse_items(0, 0, 2, &[], b"JM\0\0", false).unwrap();
            game.clients[0].corpses.push(2);
        } else {
            loot.inventory(0);
        }
        area.st.loot = Some(loot);
        if !loaded {
            area.player_death(0);
            area.sync_players_out(&mut game);
            assert!(area.resurrect(&mut game, 0, 1));
            assert_eq!(cells(&area, 100, 100), [[DEAD; 3]; 3]);
        }
        area.relocate_player_to_room(0, 105, 100, Some(1));
        game.clients[0].unit.as_mut().unwrap().position = (105, 100);
        if loaded {
            area.place_loaded_body(0, 2, (100, 100), Some(1));
        }
        let town = [[0, PLAYER, 0], [PLAYER, CENTER, PLAYER], [0, PLAYER, 0]];
        assert_eq!(cells(&area, 105, 100), town);
        let mask = if loaded { 0 } else { DEAD };
        assert_eq!(cells(&area, 100, 100), [[mask; 3]; 3]);

        // A 2x2 removal reaches the negative diagonal. Unlink also removes the
        // two positive arms and the center presence bit, even on a shared grid.
        area.map_mut().add_vector(Some(1), 100, 100, 3, 3, CENTER | COLLIDE_MONSTER);
        let guid = area.st.combat.corpses[0].guid;
        assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, guid, false), Some(Status::Ok));
        assert!(area.st.combat.corpses.is_empty());
        assert!(area.st.loot.as_ref().unwrap().corpses.is_empty());
        let c = mask | COLLIDE_MONSTER;
        let arm = c | COLLIDE_UNIT_RELATED;
        let corner = c | CENTER;
        assert_eq!(cells(&area, 100, 100), [[arm, arm, corner], [arm, c, arm], [corner, arm, corner]]);
        assert_eq!(cells(&area, 105, 100), town);
    }
}
