//! A broken set piece leaves the other pieces without their shared bonus until a gear check.

use super::{DataRoot, LiveWorld, Peer, ServerMessage, admit, advance, data, frames, s2c};
use crate::{
    egress::frame::STATE_JOINING,
    item::{
        affix::apply_affix_stats,
        drop::quality,
        generate::{PAGE_NONE, flag, mode, stat::DURABILITY},
        item_save_replenish_tests::make_item,
        pickup::Inventory,
        stats::sync_player,
    },
    monster::live::stat::STRENGTH,
    seed::Seed,
};

fn inventory(world: &LiveWorld, client: usize) -> &Inventory {
    world.area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == client).unwrap()
}

#[track_caller]
fn check_strength(world: &LiveWorld, bonus: i32) {
    let player = world.player_unit_id(1).unwrap();
    assert_eq!(inventory(world, 1).item_stats.get(&(STRENGTH << 16)).copied().unwrap_or(0), bonus);
    assert_eq!(world.area.st.units[player as usize].stat(STRENGTH), 60 + bonus);
}

fn break_mitts(world: &mut LiveWorld) {
    let player = world.player_unit_id(1).unwrap();
    world.area.st.units[player as usize].set(STRENGTH, 60);
    let loot = world.area.st.loot.as_mut().unwrap();
    let pieces: [(&[u8], u8); 3] = [(b"Arctic Furs", 3), (b"Arctic Binding", 8), (b"Arctic Mitts", 10)];
    for (name, loc) in pieces {
        let guid = loot.create_item_unit().0;
        let tables = &loot.data.tables;
        let (index, row) = tables.sets.iter().enumerate().find(|(_, row)| row.name == name).unwrap();
        let mut item = make_item(tables, guid, &row.code.to_le_bytes(), mode::EQUIPMENT, PAGE_NONE, loc);
        item.quality = quality::SET;
        item.file_index = index as i32;
        apply_affix_stats(tables, &mut item, 4, None);
        loot.inventory(1).items.push(item);
    }
    let inv = loot.inventory(1);
    let gloves = inv.at_body_loc(10).unwrap();
    inv.items[gloves].set(DURABILITY, 1);
    let guid = inv.items[gloves].guid;
    sync_player(&mut world.area.st, player, 1);
    check_strength(world, 5);

    // The next armour wear roll consumes the last durability point.
    world.area.st.units[player as usize].seed = Seed::from_words(0, 1);
    world.area.with_ctx(|ctx| ctx.reduce_durability(player, guid));
    check_strength(world, 0);
    assert_ne!(inventory(world, 1).items[gloves].flags & flag::BROKEN, 0);
}

fn updates(world: &mut LiveWorld, peer: Peer) -> Vec<ServerMessage> {
    let mut packets = Vec::new();
    frames(world.flush(peer, false), &mut packets);
    packets.iter()
        .filter(|p| matches!(p[0], 0x3E | 0x47 | 0x48 | 0x53 | 0x7D | 0x9C | 0x9D))
        .map(|p| ServerMessage::decode(p).unwrap())
        .collect()
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn drift_restores_the_two_piece_bonus_in_another_act() {
    let mut world = LiveWorld::create_game(None, &DataRoot::legacy(&data()), true, 0, false, 1).unwrap();
    let local = admit(&mut world, 1, b"Local", 0);
    let wearer = admit(&mut world, 2, b"Wearer", 1);
    advance(&mut world, 1);
    for peer in [local, wearer] {
        world.flush(peer, false);
    }
    break_mitts(&mut world);
    advance(&mut world, 1);
    assert!(updates(&mut world, local).is_empty());
    let broken = updates(&mut world, wearer);
    assert!(broken.iter().any(|m| matches!(m, ServerMessage::ItemStats(_))));
    assert!(broken.iter().any(|m| matches!(m, ServerMessage::SetItemState(s) if s.unit_id == 2 && s.flag == flag::BROKEN)));

    world.act_slot_mut(0).env.ticks = 16 * 128 - 1;
    advance(&mut world, 1);
    check_strength(&world, 0);
    assert!(updates(&mut world, local).is_empty());
    assert!(updates(&mut world, wearer).is_empty());

    world.act_slot_mut(0).env.ticks = 17 * 128 - 1;
    advance(&mut world, 1);
    check_strength(&world, 5);
    let inv = inventory(&world, 1);
    assert_ne!(inv.items[inv.at_body_loc(10).unwrap()].flags & flag::BROKEN, 0);
    let refresh = |unit_id| [
        ServerMessage::Relator1(s2c::Relator1 { unit_id, ..Default::default() }),
        ServerMessage::Relator2(s2c::Relator2 { unit_id, ..Default::default() }),
    ];
    let timer = ServerMessage::ActTimer(s2c::ActTimer { index: 2, ticks: 17 * 128, eclipse: 0 });
    let [first, second] = refresh(1);
    assert_eq!(updates(&mut world, local), [timer, first, second]);
    assert_eq!(updates(&mut world, wearer), refresh(2));
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn clock_links_equipment_before_a_later_monster_update_in_the_same_room() {
    let mut world = LiveWorld::create_game(None, &DataRoot::legacy(&data()), true, 0, false, 1).unwrap();
    let local = admit(&mut world, 1, b"Local", 0);
    admit(&mut world, 2, b"Away", 1);
    advance(&mut world, 1);
    world.flush(local, false);

    world.act_slot_mut(0).env.ticks = 17 * 128 - 1;
    world.update_act_environments();
    // Both players are linked in client list order before the room pass.
    assert_eq!(world.game.update_list, [1, 0]);

    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let guid = world.spawn_quest_monster(0x93, room, x + 3, y).unwrap();
    let monster = world.area.with_ctx(|ctx| ctx.find_monster(guid)).unwrap() as usize;
    assert_eq!(world.area.st.units[monster].room, room);
    world.area.st.units[monster].upgrade_life = true;
    world.area.game_loop(&mut world.game).unwrap();
    let mut packets = Vec::new();
    frames(world.flush(local, false), &mut packets);
    let order: Vec<_> = packets.iter().map(|p| p[0]).filter(|op| matches!(*op, 0x53 | 0x0C | 0x47 | 0x48)).collect();
    assert_eq!(order, [0x53, 0x0C, 0x47, 0x48]);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn equipment_recheck_precedes_the_in_game_gate_and_skips_unresolved_players() {
    let mut world = LiveWorld::create_game(None, &DataRoot::legacy(&data()), true, 0, false, 1).unwrap();
    let detached = admit(&mut world, 1, b"Detached", 0);
    let wearer = admit(&mut world, 2, b"Wearer", 0);
    let missing = admit(&mut world, 3, b"Missing", 0);
    advance(&mut world, 1);
    break_mitts(&mut world);
    advance(&mut world, 1);
    for peer in [detached, wearer, missing] {
        world.flush(peer, false);
    }

    world.area.remove_player(0);
    world.game.clients[1].connection_state = STATE_JOINING;
    world.game.clients[2].unit = None;
    world.act_slot_mut(0).env.ticks = 17 * 128 - 1;
    world.update_act_environments();
    check_strength(&world, 5);
    assert_eq!(world.game.update_list, [1]);
    assert!(!inventory(&world, 0).refresh);
    assert!(inventory(&world, 1).refresh);
    assert!(!inventory(&world, 2).refresh);
    // No eligible timer recipient. The inventory refresh waits for ordinary egress.
    for peer in [detached, wearer, missing] {
        assert!(updates(&mut world, peer).is_empty());
    }
}
