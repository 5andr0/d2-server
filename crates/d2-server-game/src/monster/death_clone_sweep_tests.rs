//! Ground clones created when the player already has sixteen bodies.

use super::amazon_summons::take_packets;
use super::inventory_moves::{LOOT_SEED, carry, equipped, install_arms, item_packets, loot_data, on_cursor};
use super::*;
use crate::egress::frame::{Game, STATE_IN_GAME};
use crate::item::drop_spot::{ITEM_COLLISION, open_area};
use crate::item::ground::Loot;
use crate::item::pickup::UNIT_ITEM;
use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_items::items::ItemAction;

/// Run the no-body death item path at the new frame, before its client pass.
fn drop_clones<const N: usize>(area: &mut Area, game: &mut Game, expected: [(u32, u32); N]) -> [u32; N] {
    let mut dropped = Vec::new();
    area.game_loop_with(
        game,
        &mut |area, _| {
            dropped = area.with_ctx(|ctx| ctx.death_items(0, None).unwrap()).dropped;
            Ok(())
        },
        &mut |_, _, _| Ok(()),
    ).unwrap();

    let loot = area.st.loot.as_ref().unwrap();
    assert_eq!(dropped.len(), N);
    let clones = expected.map(|(original, stamp)| {
        let &(_, guid, _, _) = dropped.iter().find(|&&(id, ..)| id == original).unwrap();
        assert!(!expected.iter().any(|&(id, _)| id == guid));
        let ground = &loot.items[loot.find(guid).unwrap()];
        assert_eq!((ground.room, ground.item.action_stamp), (Some(1), stamp));
        guid
    });
    for client in 0..3 {
        let packets = take_packets(game, client);
        assert!(packets.iter().all(|p| p[0] != 0x0A));
        let items = item_packets(&packets);
        for guid in clones {
            let seen = items.iter().any(|p| p.item == guid && p.action == ItemAction::DropToGround);
            assert_eq!(seen, client != 2, "client {client}, clone {guid}");
        }
    }
    clones
}

fn check_removals(area: &mut Area, game: &mut Game, frame: u32, expected: [&[u32]; 3]) {
    area.game_loop(game).unwrap();
    assert_eq!(game.frame, frame);
    for (client, guids) in expected.into_iter().enumerate() {
        let sent: Vec<_> = take_packets(game, client).into_iter().filter(|p| p[0] == 0x0A).collect();
        let removals: Vec<_> = guids.iter()
            .map(|&unit_id| ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_ITEM, unit_id }).encode())
            .collect();
        assert_eq!(sent, removals, "frame {frame}, client {client}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fresh_death_clones_release_cells_on_sweep_and_notify_only_next_frame_neighbors_once() {
    let mut late = observer_client(0xFFFF).client;
    late.client_no = 3;
    late.guid = 3;
    late.unit.as_mut().unwrap().position = (110, 110);
    let clients = vec![archer_client(0xFFFF, 0).client, observer_client(0xFFFF).client, late];
    let mut game = Game { frame: 1499, clients, ..Default::default() };
    for (client, room) in game.clients.iter_mut().zip(1..=3) {
        client.connection_state = STATE_IN_GAME;
        client.room = Some(room);
        client.adjacent_rooms = vec![room];
    }
    game.clients[1].adjacent_rooms.push(1);
    let players = [archer_spec(), observer_spec(), PlayerSpec { client: 2, ..observer_spec() }];
    let mut area = Area::new(monster_rules(1, [8, 8, 8]), &game, &players, &[]);
    area.st.map = open_area(1, (0, 0), 200);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    let staff = carry(&mut loot, b"msf ", on_cursor(None));
    let armor = carry(&mut loot, b"qui ", equipped(3));
    let sword = carry(&mut loot, b"ssd ", equipped(4));
    area.st.loot = Some(loot);
    install_arms(&mut area);
    let [quest, armor, sword] = drop_clones(&mut area, &mut game, [(staff, 0), (armor, 16_500), (sword, 16_500)]);
    assert_eq!(game.frame, 1500);
    let axe = carry(area.st.loot.as_mut().unwrap(), b"hax ", equipped(4));
    let [axe] = drop_clones(&mut area, &mut game, [(axe, 16_501)]);
    assert_eq!(game.frame, 1501);

    let ids = [quest, armor, sword, axe];
    let loot = area.st.loot.as_ref().unwrap();
    let cells = ids.map(|id| loot.items[loot.find(id).unwrap()].item.pos);
    let check_ground = |area: &Area, present: &[u32]| {
        let loot = area.st.loot.as_ref().unwrap();
        assert_eq!(loot.items.len(), present.len());
        for (id, (x, y)) in ids.into_iter().zip(cells) {
            let live = present.contains(&id);
            assert_eq!(loot.find(id).is_some(), live, "clone {id}");
            let mask = area.st.map.cell_mask_or_blocked(Some(1), x, y, ITEM_COLLISION);
            assert_eq!(mask, if live { ITEM_COLLISION } else { 0 }, "clone {id} at ({x}, {y})");
        }
    };
    const NONE: [&[u32]; 3] = [&[]; 3];
    game.frame = 16_498;
    check_removals(&mut area, &mut game, 16_499, NONE);
    check_ground(&area, &ids);
    check_removals(&mut area, &mut game, 16_500, NONE);
    check_ground(&area, &[quest, axe]);
    assert_eq!(area.st.loot.as_ref().unwrap().deleted, [(Some(1), UNIT_ITEM, sword), (Some(1), UNIT_ITEM, armor)]);

    // The room scan and the delete list both reverse order. The incoming
    // observer never saw these drops, but receives both in creation order.
    game.clients[1].adjacent_rooms = vec![2];
    game.clients[2].adjacent_rooms.push(1);
    check_removals(&mut area, &mut game, 16_501, [&[armor, sword], &[], &[armor, sword]]);
    check_ground(&area, &[quest, axe]);
    assert!(area.st.loot.as_ref().unwrap().deleted.is_empty());
    check_removals(&mut area, &mut game, 16_502, NONE);

    // The axe reached its deadline at 16501, between sweeps.
    game.frame = 17_998;
    check_removals(&mut area, &mut game, 17_999, NONE);
    check_ground(&area, &[quest, axe]);
    check_removals(&mut area, &mut game, 18_000, NONE);
    check_ground(&area, &[quest]);
    assert_eq!(area.st.loot.as_ref().unwrap().deleted, [(Some(1), UNIT_ITEM, axe)]);
    game.clients[1].adjacent_rooms.push(1);
    game.clients[2].adjacent_rooms = vec![3];
    check_removals(&mut area, &mut game, 18_001, [&[axe], &[axe], &[]]);
    assert!(area.st.loot.as_ref().unwrap().deleted.is_empty());
    game.clients[2].adjacent_rooms.push(1);
    check_removals(&mut area, &mut game, 18_002, NONE);
    check_ground(&area, &[quest]);
}
