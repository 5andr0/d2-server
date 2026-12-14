use super::{CollisionMap, DynamicPath, FLAG_ROOM_CHANGED, Game, PlayerUnit, player_init, remove_player, update_player_path_visibility};
use crate::{egress::frame::Client, path::{FLAG_ACTIVE, PathEnv, RoomGrid}};

fn crossing() -> (CollisionMap, DynamicPath) {
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(100, 100, 10, 10, false));
    map.add_room(RoomGrid::new(110, 100, 10, 10, false));
    let path = DynamicPath::new_player(109, 105, Some(0), 2);
    path.add_unit_collision(&mut map);
    (map, path)
}

#[test]
fn crossing_without_observers_consumes_only_the_room_flag_before_arrival() {
    let (mut map, mut path) = crossing();
    let mut game = Game::default();
    game.clients.push(Client::default());
    let mut env = PathEnv { map: &mut map, target: None, owner_collision_removable: true, can_be_in_town: true, seed: None };
    path.set_sp1(114, 105);
    assert!(path.calculate_path(&mut env, false) > 0);
    path.set_velocities(4096);
    assert!(path.advance_unit_along_path(&mut env, 0x400));
    assert_eq!((path.room_next, path.room), (Some(0), Some(1)));
    let pending = path.flags;
    assert_ne!(pending & FLAG_ROOM_CHANGED, 0);
    assert_ne!(pending & FLAG_ACTIVE, 0);

    update_player_path_visibility(&mut game, None, &[PlayerUnit::default()], 0, &mut path);
    assert_eq!(path.flags, pending & !FLAG_ROOM_CHANGED);
    assert_eq!(path.room_next, Some(0));
    assert!(game.clients[0].queue.chain().is_empty());
    assert!(path.advance_unit_along_path(&mut env, 0x400));
    assert_eq!(path.flags & FLAG_ROOM_CHANGED, 0);
}

#[test]
fn relocation_notifies_an_observer_once_and_rearms_on_return() {
    let (mut map, mut path) = crossing();
    let mut game = Game::default();
    game.clients.push(Client { guid: 1, char_name: b"Walker".to_vec(), ..Client::default() });
    game.clients.push(Client { guid: 2, room: Some(0), ..Client::default() });
    let mut players = [PlayerUnit::default(), PlayerUnit::default()];
    assert!(path.move_unit_to_position(&mut map, Some(1), [114, 105]));
    update_player_path_visibility(&mut game, None, &players, 0, &mut path);
    assert_eq!(path.flags & FLAG_ROOM_CHANGED, 0);
    update_player_path_visibility(&mut game, None, &players, 0, &mut path);
    assert_eq!(game.clients[1].queue.chain().concat(), remove_player(1));

    assert!(path.move_unit_to_position(&mut map, Some(0), [105, 105]));
    assert_ne!(path.flags & FLAG_ROOM_CHANGED, 0);
    assert_eq!(path.room_next, Some(1));
    players[0].position = path.subtile();
    players[0].room = path.room;
    update_player_path_visibility(&mut game, None, &players, 0, &mut path);
    assert_eq!(path.flags & FLAG_ROOM_CHANGED, 0);
    let mut expected = remove_player(1);
    expected.extend(player_init(&game, None, &players, 0, 1).concat());
    assert_eq!(game.clients[1].queue.chain().concat(), expected);
}
