//! Player placement and the first return to idle in the live world.

use super::super::{
    CastPacket, ServerMessage,
    itemtail_tests::{carried, messages},
};
use super::{ConnectionId, LiveWorld, Peer, PeerIdentity, admit_pair, moving, player, pmode, start_run, step, two_players};
use crate::{
    data_source::DataRoot,
    item::{
        generate::{PAGE_NONE, mode},
        ground::Loot,
    },
    world::generated::COMMITTED_MAP_SEED,
};

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn town_placement_selects_idle_before_the_first_frame_unless_the_cursor_is_occupied() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let first = player(1, b"Walker", 0);
    let mut second = player(2, b"Holder", 0);
    let mut world = LiveWorld::create(&DataRoot::legacy(&data), &first, COMMITTED_MAP_SEED).unwrap();
    let mut loot = Loot::new(world.area.st.loot.as_ref().unwrap().data.clone(), 1);
    let key = carried(&mut loot, *b"key ", mode::CURSOR, PAGE_NONE, (0, 0));
    loot.inventory(0).items.push(key);
    let list = loot.carried_item_list(0);
    let records = d2_save::item_save::read_item_list(&list, &mut 0, loot.data.item_save.as_ref().unwrap()).unwrap();
    second.items = Some((records, list));

    let [observer, owner] = [1, 2].map(|id| Peer { identity: PeerIdentity(id), connection: ConnectionId(u64::from(id)) });
    world.admit(observer, first.client.clone(), &first, &[], None, &|_, _, _| Ok(())).unwrap();
    step(&mut world);
    world.flush(observer, false);
    world.admit(owner, second.client.clone(), &second, &[], None, &|_, _, _| Ok(())).unwrap();
    assert!(world.area.st.loot.as_mut().unwrap().inventory(1).hand_item().is_some());
    assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::TOWN_NEUTRAL));
    assert_eq!(world.area.player_mode_mut(1).copied(), Some(pmode::NEUTRAL));
    assert!(world.area.st.units.iter().find(|u| u.client == Some(1)).unwrap().do_update);
    assert_join_stop(&mut world, owner, &[observer], 2);
    assert_eq!(world.area.player_mode_mut(1).copied(), Some(pmode::NEUTRAL));

    let act = &world.act_slot(0).world;
    let field = act.rooms.iter().position(|room| room.level == 2).unwrap();
    assert_eq!(world.area.player_idle_mode(Some(act.global_room(field))), pmode::NEUTRAL);
    assert_eq!(world.area.player_idle_mode(None), pmode::NEUTRAL);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn observers_receive_the_placement_stop_after_player_initialization() {
    let (mut world, observers) = two_players();
    let hero = player(3, b"Newcomer", 0);
    let owner = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    world.admit(owner, hero.client.clone(), &hero, &[], None, &|_, _, _| Ok(())).unwrap();
    assert_join_stop(&mut world, owner, &observers, 3);
}

fn assert_join_stop(world: &mut LiveWorld, owner: Peer, observers: &[Peer], guid: u32) {
    step(world);
    let stop = |message: &ServerMessage| {
        matches!(message, ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id, hit_class: 7, hit_type: 0, .. }) if *unit_id == guid)
    };
    assert!(!messages(world, owner).iter().any(stop));
    for &observer in observers {
        let sent = messages(world, observer);
        assert_eq!(sent.iter().filter(|m| stop(m)).count(), 2);
        assert!(sent.windows(4).any(|window| matches!(window,
            [init, ServerMessage::PlayerInProximity(end), update, ServerMessage::SetState(state)]
                if stop(init) && end.unit_id == guid && init == update && state.unit_id == guid
        )));
    }
    step(world);
    for &observer in observers {
        assert!(!messages(world, observer).iter().any(stop));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn town_run_returns_to_town_idle_on_arrival_and_only_observers_receive_the_stop() {
    let mut runner = player(1, b"Runner", 0);
    runner.client.unit.as_mut().unwrap().max_stamina = 100 << 8;
    let (mut world, [owner, observer]) = admit_pair(runner, player(2, b"Watcher", 0), COMMITTED_MAP_SEED);
    assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::TOWN_NEUTRAL));
    start_run(&mut world, owner, 0);
    assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::RUN));
    for _ in 0..200 {
        step(&mut world);
        if moving(&world, 0).is_none() {
            break;
        }
    }
    assert_eq!(moving(&world, 0), None);
    assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::TOWN_NEUTRAL));
    let stop = |message: &ServerMessage| {
        matches!(message, ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id: 1, hit_class: 7, hit_type: 0, .. }))
    };
    assert!(!messages(&mut world, owner).iter().any(stop));
    assert!(messages(&mut world, observer).iter().any(stop));
}
