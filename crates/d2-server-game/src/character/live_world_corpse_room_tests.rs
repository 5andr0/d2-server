//! Retiring a room clears the live paths but keeps the bodies available for recovery.

use super::*;
use crate::character::live_world::{RELOCATE_MASK, prepare, relocate};
use crate::path::{COLLIDE_PLAYER, COLLIDE_UNIT_RELATED};

fn activate(world: &mut LiveWorld, room: usize) {
    let act = &mut world.acts[0].as_mut().unwrap().world;
    world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), 0, |map| act.init_room_ex(map, room)).unwrap();
    world.with_frame_state(prepare).unwrap().unwrap();
}

fn visit(world: &mut LiveWorld, client: usize, room: usize, at: [i32; 2]) {
    world.with_frame_state(|s, a, g| relocate(s, a, g, client, room, at)).unwrap().unwrap();
    assert_eq!(world.game.clients[client].unit_room, Some(room as u32));
}

/// Two centers two subtiles apart share one arm. Leave space to return on either side.
fn field(world: &mut LiveWorld, peers: [Peer; 2]) -> (usize, [i32; 2]) {
    const STONY_FIELD: i32 = 4;
    for room in 0..world.act_slot(0).world.rooms.len() {
        let r = world.act_slot(0).world.rooms[room];
        if r.level != STONY_FIELD {
            continue;
        }
        activate(world, room);
        let [left, top] = r.origin.map(|v| v * 5);
        let [width, height] = r.size.map(|v| v * 5);
        for y in top + 3..top + height - 3 {
            for x in left + 6..left + width - 8 {
                if [-4, 0, 2, 6].iter().any(|&dx| world.area.map().block_all_width(Some(room), x + dx, y, 2, RELOCATE_MASK) != 0) {
                    continue;
                }
                visit(world, 0, room, [x, y]);
                visit(world, 1, room, [x + 2, y]);
                frame(world, peers);
                return (room, [x, y]);
            }
        }
    }
    panic!("no clear strip in the Stony Field");
}

fn die(world: &mut LiveWorld, client: usize, loss: i32) -> u32 {
    let unit = world.player_unit_id(client).unwrap();
    world.area.st.combat.exp_loss.insert(unit, loss);
    world.area.player_death(unit);
    world.area.sync_players_out(&mut world.game);
    world.game.clients[client].corpses[0]
}

fn retire(world: &mut LiveWorld, peers: [Peer; 2], room: usize) {
    let last_sample = (world.game.frame / 12 + 11) * 12;
    while world.game.frame < last_sample {
        frame(world, peers);
    }
    assert!(!world.act_slot(0).world.activation.is_allocated(room));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn inactive_departure_saves_zero_coordinates_and_leaves_the_other_body_in_the_field() {
    let (mut world, peers, mut admission, tables) = pair();
    let [owner, other] = peers;
    let (room, [x, y]) = field(&mut world, peers);
    let experience = world.game.clients[0].unit.unwrap().experience;
    let first = die(&mut world, 0, 400);
    let second = die(&mut world, 1, 200);
    frame(&mut world, peers);
    let (sx, sy, list) = world.save_state(owner).corpse.unwrap().unwrap();
    assert_eq!((sx, sy), (x as u32, y as u32));
    let original = arms(&world.area.st.loot.as_ref().unwrap().corpses[0].inventory);
    for peer in peers {
        world.apply(peer, &ClientOwnerLayout::Resurrect(c2s::Resurrect {}).encode());
    }
    frame(&mut world, peers);
    retire(&mut world, peers, room);
    world.depart(owner, LiveDeparture::Left);
    let save = world.save_state(owner);
    assert_eq!(save.corpse, Some(Some((0, 0, list))));
    let loot = world.area.st.loot.as_ref().unwrap();
    assert!(!loot.deleted.iter().any(|&(_, kind, guid)| kind == 0 && guid == first));
    assert_eq!(loot.corpses.iter().map(|b| b.guid).collect::<Vec<_>>(), [second]);

    admission.set_live_save(save);
    let bytes = admission.network_save().unwrap().unwrap();
    let at = tables.player_items(&bytes).unwrap().0.start;
    let params = d2_save::layout::item_lists::Params { expansion: true, mercenary: false };
    let records = d2_save::item_save::read_item_section_records(&bytes, at, &params, tables.item_save_tables()).unwrap();
    let [saved] = records.corpses.as_slice() else { panic!("expected one saved body") };
    assert_eq!((saved.x, saved.y), (0, 0));
    let (_, player) = load(&tables, NAME, 3, &bytes);
    let back = Peer { identity: owner.identity, connection: ConnectionId(3) };
    join(&mut world, back, &player);
    let peers = [back, other];
    let new = world.game.clients[2].corpses[0];
    assert!(![1, 2, 3, first, second].contains(&new));
    let joined = frame(&mut world, peers);
    check_reveal(&joined[0], 3, new, false, 1);
    check_reveal(&joined[1], 3, new, false, 2);
    for sent in joined {
        assert!(!sent.iter().any(|m| removal(m, first)));
    }
    let loot = world.area.st.loot.as_ref().unwrap();
    let restored = arms(&loot.corpses.iter().find(|b| b.guid == new).unwrap().inventory);
    assert!(restored.iter().all(|guid| !original.contains(guid)));
    // A pending experience award is local to the old game unit.
    pickup(&mut world, peers, new, 0x5d);
    assert_eq!(world.game.clients[2].unit.unwrap().experience, experience);
    assert_eq!(arms(world.area.st.loot.as_mut().unwrap().inventory(2)), restored);

    activate(&mut world, room);
    visit(&mut world, 1, room, [x + 6, y]);
    let [_, sent] = frame(&mut world, peers);
    let [kept] = world.area.st.combat.corpses.as_slice() else { panic!("expected the other owner's body") };
    assert_eq!((kept.guid, kept.pos, kept.experience), (second, (x + 2, y), 150));
    assert!(sent.iter().any(|m| matches!(m, ServerMessage::CreatePlayer(u) if u.unit_id == second)));
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::CreatePlayer(u) if u.unit_id == first)));
}

fn body_syncs(sent: &[ServerMessage]) -> Vec<(u32, u32, bool)> {
    sent.iter().filter_map(|m| match m {
        ServerMessage::Motion(ServerMotion::Corpse { player_message: true, owner, corpse, assign }) => Some((*owner, *corpse, *assign)),
        _ => None,
    }).collect()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn touching_bodies_survive_two_returns_and_partial_pickup_in_reverse_order() {
    let (mut world, peers, _, _) = pair();
    let [owner, other] = peers;
    let (room, [x, y]) = field(&mut world, peers);
    fill_grid_with_ruby_on_cursor(&mut world);
    let experience = |w: &LiveWorld| [0, 1].map(|i| w.game.clients[i].unit.unwrap().experience);
    let [a, b] = experience(&world);
    let first = die(&mut world, 0, 400);
    let second = die(&mut world, 1, 200);
    let bodies = &world.area.st.loot.as_ref().unwrap().corpses;
    let [left, right] = [0, 1].map(|i| arms(&bodies[i].inventory));
    let gem = bodies[0].inventory.items.iter().find(|i| i.code == RUBY).unwrap().guid;
    for sent in frame(&mut world, peers) {
        assert_eq!(body_syncs(&sent), [(2, second, true), (1, first, true)]);
        check_hidden(&sent, gem);
    }
    let line = |w: &LiveWorld| [-1, 0, 1, 2, 3].map(|dx| {
        w.area.map().cell(Some(room), x + dx, y).unwrap() & (COLLIDE_PLAYER | COLLIDE_UNIT_RELATED | 0x8000)
    });
    assert_eq!(line(&world), [0x8000; 5]);
    let p = COLLIDE_PLAYER;
    let center = p | COLLIDE_UNIT_RELATED;
    for (resurrect, order) in [(true, [1, 0]), (false, [0, 1])] {
        for (i, peer) in peers.into_iter().enumerate() {
            if resurrect {
                world.apply(peer, &ClientOwnerLayout::Resurrect(c2s::Resurrect {}).encode());
            } else {
                world.warp_to_start(i).unwrap();
            }
        }
        for sent in frame(&mut world, peers) {
            let hidden: Vec<_> = sent.iter().filter_map(|m| match m {
                ServerMessage::RemoveUnit(u) if u.unit_type == 0 && [first, second].contains(&u.unit_id) => Some(u.unit_id),
                _ => None,
            }).collect();
            assert_eq!(hidden, [second, first]);
        }
        retire(&mut world, peers, room);
        for peer in peers {
            let (sx, sy, _) = world.save_state(peer).corpse.unwrap().unwrap();
            assert_eq!((sx, sy), (0, 0));
        }
        activate(&mut world, room);
        for client in order {
            visit(&mut world, client, room, [if client == 0 { x - 4 } else { x + 6 }, y]);
            let sent = frame(&mut world, peers);
            assert_eq!(body_syncs(&sent[client]), [(2, second, false), (1, first, false)]);
            assert!(body_syncs(&sent[1 - client]).is_empty());
            for view in &sent {
                check_hidden(view, gem);
                for body in [first, second] {
                    super::super::check_private_body_inventory(view, body);
                }
            }
        }
        assert_eq!(line(&world), [p, center, p, center, p]);
        let (sx, sy, _) = world.save_state(owner).corpse.unwrap().unwrap();
        assert_eq!((sx, sy), (x as u32, y as u32));
        if resurrect {
            // Both bodies are in reach. The other player has no loot permission.
            world.apply(other, &ClientMessage::PickupItem(c2s::PickupItem { unit_type: 0, unit_id: first, to_cursor: 0 }).encode());
            for sent in frame(&mut world, peers) {
                for guid in left.into_iter().chain([gem]) {
                    check_hidden(&sent, guid);
                }
                assert!(!sent.iter().any(|m| removal(m, first)));
            }
            assert_eq!(experience(&world), [a, b]);
            assert_eq!(world.area.st.combat.corpses[0].experience, 300);
            for sent in pickup(&mut world, peers, first, 0x17) {
                check_equipment(&sent, 1, left);
                check_hidden(&sent, gem);
                assert!(!sent.iter().any(|m| removal(m, first) || removal(m, second)));
            }
            assert_eq!(line(&world), [p, center, p, center, p]);
        }
        assert_eq!(experience(&world), [a + 300, b]);
        assert_eq!(world.area.st.combat.corpses.iter().map(|c| (c.guid, c.experience)).collect::<Vec<_>>(), [(first, 0), (second, 150)]);
    }

    // Collision is a bitmask. Removing the right body clears the shared arm too.
    for sent in pickup(&mut world, [other, owner], second, 0x5d) {
        check_equipment(&sent, 2, right);
        check_unlink(&sent, 2, second);
        assert!(!sent.iter().any(|m| removal(m, first)));
    }
    assert_eq!(line(&world), [p, center, 0, 0, 0]);
    let inventory = world.area.st.loot.as_mut().unwrap().inventory(0);
    let potion = inventory.items.iter().find(|i| i.mode == mode::CONTAINER && i.pos == (0, 0)).unwrap().guid;
    world.apply(owner, &ClientMessage::ShiftClickToBelt(c2s::ShiftClickToBelt { item_id: potion }).encode());
    let [mine, theirs] = pickup(&mut world, peers, first, 0x5d);
    check_unlink(&mine, 1, first);
    check_unlink(&theirs, 1, first);
    check_hidden(&theirs, gem);
    assert!(mine.iter().any(|m| matches!(m, ServerMessage::ItemWorld(i) if i.item_id == gem && i.action == 4)));
    assert_eq!(line(&world), [0; 5]);
    assert_eq!(experience(&world), [a + 300, b + 150]);
    assert!(world.area.st.combat.corpses.is_empty());
    assert!(world.area.st.loot.as_ref().unwrap().corpses.is_empty());
    for peer in peers {
        assert_eq!(world.save_state(peer).corpse, Some(None));
    }
}
