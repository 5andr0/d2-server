//! NPC healing and session cleanup, plus non-identify item effects.

use super::inventory_moves::{item_packets, loot_area, move_packet, of, stored};
use super::*;
use crate::item::pickup::Status;
use crate::monster::states::StatList;
use crate::quest::Quests;

/// AI reset event.
const SOUND_AIRESET: u16 = 10;
const STATE_FREEZE: u32 = 1;
const STATE_POISON: u32 = 2;

fn game() -> crate::egress::frame::Game {
    crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() }
}

/// The packets queued to client 0 since the last call (0x3E takes its 34 queued bytes).
fn take_queued(game: &mut crate::egress::frame::Game) -> Vec<Vec<u8>> {
    let bytes: Vec<u8> = game.clients[0].queue.chain().concat();
    game.clients[0].queue = Default::default();
    let mut rest = &bytes[..];
    let mut out = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(mut size) = s2c_frame_len(rest) else {
            panic!("unsplittable server packet {:02x?}", &rest[..rest.len().min(16)])
        };
        if rest[0] == 0x3E {
            size = 34;
        }
        out.push(rest[..size].to_vec());
        rest = &rest[size..];
    }
    out
}

fn npc_packet(opcode: u8, guid: u32) -> Vec<u8> {
    let mut p = vec![opcode, 1, 0, 0, 0];
    p.extend_from_slice(&guid.to_le_bytes());
    p
}

/// A state list of `state` on the archer.
fn poison_like(area: &mut Area, state: u32) {
    let rules = area.st.rules.states.clone();
    let unit = &mut area.st.units[0];
    unit.states.set(&rules, state, true);
    let mut list = StatList::new(2, 1000, 1, 1);
    list.state = state;
    unit.states.attach(list);
}

/// Advancing the active healer's record to state 1 restores life and mana, removes poison and freeze
/// and plays sound 10. Full stamina needs no update. Repeated requests and other healers have no
/// effect.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn akara_heals_the_player_of_her_interaction() {
    let (mut area, _) = loot_area(&[]);
    let mut game = game();
    let npc = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER).unwrap().id;
    let guid = area.st.units[npc as usize].guid;
    area.st.units[npc as usize].class_id = 0x94;
    area.st.units[npc as usize].pos = area.st.units[0].pos;
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.hitpoints = 1 << 8;
    let (max_life, max_mana) = (vitals.max_life, vitals.max_mana);

    // Not the interaction unit: the session moves, nothing heals.
    let mut quests = Quests::new(1, true, 0);
    quests.sessions.push((guid, 0));
    area.set_quests(quests);
    assert_eq!(area.npc_state_interact(&mut game, 0, &npc_packet(0x2F, guid)), Status::Ok);
    assert!(take_queued(&mut game).is_empty());
    assert_eq!(game.clients[0].unit.unwrap().hitpoints, 1 << 8);
    assert!(area.st.ai.sounds.is_empty());

    // The interaction unit in state 0.
    let quests = area.quests_mut().unwrap();
    quests.sessions.clear();
    quests.moved_sessions.clear();
    quests.sessions.push((guid, 0));
    area.st.loot.as_mut().unwrap().inventory(0).interact = Some((1, guid));
    poison_like(&mut area, STATE_POISON);
    poison_like(&mut area, STATE_FREEZE);
    assert_eq!(area.npc_state_interact(&mut game, 0, &npc_packet(0x2F, guid)), Status::Ok);
    let sent = take_queued(&mut game);
    assert_eq!(
        sent,
        vec![crate::item::pickup::set_attribute(6, max_life as u32), crate::item::pickup::set_attribute(8, max_mana as u32)],
        "{sent:02x?}"
    );
    let vitals = game.clients[0].unit.unwrap();
    assert_eq!((vitals.hitpoints, vitals.mana), (max_life, max_mana));
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), max_life);
    for state in [STATE_POISON, STATE_FREEZE] {
        assert!(!area.st.units[0].states.get(state) && area.st.units[0].states.by_state(state).is_none(), "state {state}");
    }
    assert_eq!(area.st.ai.sounds.get(&npc), Some(&(SOUND_AIRESET, None)));

    // State 1: no second heal.
    area.st.ai.sounds.clear();
    game.clients[0].unit.as_mut().unwrap().hitpoints = 1 << 8;
    assert_eq!(area.npc_state_interact(&mut game, 0, &npc_packet(0x2F, guid)), Status::Ok);
    assert!(take_queued(&mut game).is_empty());
    assert!(area.st.ai.sounds.is_empty());

    // Ending the session clears the monster interaction.
    area.npc_cancel(&mut game, 0, guid);
    assert_eq!(area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == 0).unwrap().interact, None);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hireling_removal_follows_room_links_when_the_hireling_steps_to_the_owner() {
    use super::inventory_moves::{LOOT_SEED, loot_data};
    use crate::egress::frame;
    use crate::item::hireling::{HirelingInventory, merc_class};
    use crate::item::{generate, ground::Loot, item_save_replenish_tests::make_item, serialize::action};
    use crate::monster::live::with_dynamic_path;
    use crate::path::{CollisionMap, FLAG_POINTS_OUTSIDE_ROOM};
    use d2_gs::d2gs_messages::ServerMessage::{self, ItemOwned, ItemWorld, Relator1, Relator2};

    for (crossing, owner_linked) in [(false, false), (true, false), (false, true)] {
        let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
        game.clients[0].adjacent_rooms = vec![1, 0];
        let mut map = CollisionMap::default();
        map.add_room(RoomGrid::new(105, 90, 15, 20, false));
        map.add_room(RoomGrid::new(90, 90, 15, 20, false));
        let spawn = SpawnSpec {
            guid: 30, x: if crossing { 105 } else { 103 }, y: 100, room: if crossing { 0 } else { 1 },
            seed: (1, 2), class: None, creation_level: None,
        };
        let mut rules = monster_rules(1, [80; 3]);
        rules.class.id = merc_class::ROGUE;
        let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &[spawn], Default::default(), map);
        area.st.map_rooms = true;
        let merc = area.st.units[1].guid;
        let mut pets = vec![summon::PetList::default(); merc_load::PETTYPE_HIREABLE + 1];
        pets[merc_load::PETTYPE_HIREABLE].pets.push(merc);
        area.st.combat.summon.pets.insert(0, pets);
        let mut loot = Loot::new(loot_data(), LOOT_SEED);
        loot.inventory(0).hireling = Some(merc);
        let guid = loot.create_item_unit().0;
        let mut cap = make_item(&loot.data.tables, guid, b"cap ", generate::mode::EQUIPMENT, generate::PAGE_NONE, 1);
        cap.place_on_body(1);
        let mut hireling = HirelingInventory { guid: merc, owner_client: 0, inventory: Default::default() };
        hireling.inventory.items.push(cap);
        loot.hirelings.push(hireling);
        area.st.loot = Some(loot);
        area.st.init_mark = area.st.units.len();
        area.clear_update_data();

        if owner_linked {
            frame::link_unit(&mut game, 0);
        }
        let command = ClientMessage::DropPickupMercItem(c2s::DropPickupMercItem { body_loc: 1 }).encode();
        assert_eq!(area.merc_equip(&mut game, 0, &command), Some(Status::Ok));
        assert_eq!(game.update_list, [0]);
        let mark = frame::link_mark(&game);
        area.mark_linked_monsters(mark);
        // Both steps end in the owner's room. Only crossing the edge replaces the first link.
        with_dynamic_path(&mut area.st, 1, |path, env| {
            path.flags |= FLAG_POINTS_OUTSIDE_ROOM;
            path.set_path_position(env.map, [104 << 16, 100 << 16]);
        });
        area.relocate_monsters(&mut game);
        assert_eq!(area.st.units[1].room, Some(1));
        area.link_dirty_units(&mut game);
        area.send_unit_updates(&mut game, 0, mark, &mut |_, _, _, _| Vec::new());
        let updates: Vec<_> = take_queued(&mut game).iter()
            .filter_map(|p| ServerMessage::decode(p).ok())
            .filter(|m| matches!(m, ItemOwned(_) | ItemWorld(_) | Relator1(_) | Relator2(_)))
            .collect();
        assert_eq!(updates.len(), 5, "{updates:?}");
        let (gear, cursor) = if crossing || owner_linked {
            updates.split_at(2)
        } else {
            (&updates[3..], &updates[..3])
        };
        assert!(matches!(gear, [ItemOwned(i), Relator2(r)]
            if i.action == action::UNEQUIP && i.item_id == guid && i.owner_id == merc && r.unit_id == merc), "{gear:?}");
        assert!(matches!(cursor, [ItemWorld(i), Relator1(a), Relator2(b)]
            if i.action == action::TO_CURSOR && a.unit_id == ARCHER_GUID && b.unit_id == ARCHER_GUID), "{cursor:?}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hireling_healing_and_peer_movement_follow_first_room_links() {
    use super::inventory_moves::{LOOT_SEED, carry, loot_data};
    use crate::egress::frame;
    use crate::item::{generate, ground::Loot};
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    for potion_first in [true, false] {
        let mut peer = observer_client(0xFFFF).client;
        peer.room = Some(1);
        let mut game = Game { clients: vec![placed_archer(), peer], ..Default::default() };
        let spawn = SpawnSpec { guid: 30, x: 104, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
        let mut area = Area::new(monster_rules(1, [80; 3]), &game, &[archer_spec(), observer_spec()], &[spawn]);
        let mut loot = Loot::new(loot_data(), LOOT_SEED);
        let potions = [0, 1].map(|slot| carry(&mut loot, b"hp1 ", |item| {
            item.mode = generate::mode::BELT;
            item.page = generate::PAGE_NONE;
            item.pos = (slot, 0);
        }));
        area.st.loot = Some(loot);
        area.hire(0, 2);
        area.st.units[2].set(stat::HITPOINTS, 40 << 8);
        area.st.init_mark = area.st.units.len();
        area.clear_update_data();

        let walk = |game: &mut Game| {
            let movement = ServerMessage::PlayerMove(s2c::PlayerMove {
                unit_type: 0, unit_id: OBSERVER_GUID, flags: 1, target_x: 98, target_y: 104, hit_class: 0, x: 96, y: 104,
            });
            game.clients[1].mode_message = Some(frame::ModeMessage { owner: None, others: Some(movement.encode()) });
            frame::link_unit(game, 1);
        };
        if !potion_first {
            walk(&mut game);
        }
        assert_eq!(area.use_belt(&mut game, 0, potions[0], true), Some(Status::Ok));
        if potion_first {
            walk(&mut game);
        }
        // Extending the healing list must not move it ahead of a later walk.
        assert_eq!(area.use_belt(&mut game, 0, potions[1], true), Some(Status::Ok));
        assert!(area.st.units[2].states.get(100));
        let mark = frame::link_mark(&game);
        area.mark_linked_monsters(mark);
        area.link_dirty_units(&mut game);
        for index in 0..2 {
            area.send_unit_updates(&mut game, index, mark, &mut |_, _, _, _| Vec::new());
        }
        let opcodes = |index: usize| split_packets(&game.clients[index].queue.chain().concat()).iter().map(|p| p[0]).collect::<Vec<_>>();
        let updates = if potion_first { [0x0F, 0xA8] } else { [0xA8, 0x0F] };
        assert_eq!(opcodes(0), [0x3F, 0x9C, 0x3F, 0x9C, updates[0], updates[1]]);
        assert_eq!(opcodes(1), [0xA8]);
    }
}

/// A healing potion used on an axe affects the player and consumes only the potion. A portal scroll
/// without a portal handler clears the cursor and remains in inventory.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn potion_and_scroll_on_an_item_act_on_the_player() {
    let (mut area, g) = loot_area(&[(b"hp1 ", |i| stored(0, 0, None)(i)), (b"hax ", |i| stored(2, 0, None)(i)), (b"tsc ", |i| stored(4, 0, None)(i))]);
    let (potion, axe, scroll) = (g[0], g[1], g[2]);
    let mut game = game();
    area.st.loot.as_mut().unwrap().end_frame();
    game.clients[0].unit.as_mut().unwrap().hitpoints = 1 << 8;
    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x27, &[axe, potion])), Some(Status::Ok), "{:#?}", area.st.events);
    let used = take_queued(&mut game);
    let removal = of(&item_packets(&used), potion).into_iter().map(|w| (w.opcode, w.flags & 0x20)).collect::<Vec<_>>();
    assert_eq!(removal, vec![(0x9D, 0x20)], "{used:02x?}");
    let inventory = area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == 0).unwrap();
    assert!(inventory.items.iter().all(|i| i.guid != potion));
    assert!(inventory.items.iter().any(|i| i.guid == axe));
    assert!(!area.st.events.iter().any(|e| matches!(e, Event::Unported { what, .. } if what.contains("item target"))), "{:#?}", area.st.events);
    // The player's healing state owns the potion effect.
    assert!(game.clients[0].unit.unwrap().health_pot.is_some() || area.st.units[0].states.get(100), "{:?}", game.clients[0].unit);

    area.st.loot.as_mut().unwrap().end_frame();
    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x27, &[axe, scroll])), Some(Status::Ok));
    let failed = take_queued(&mut game);
    let mut cleared = vec![0x3F, 0xFF];
    cleared.extend_from_slice(&scroll.to_le_bytes());
    cleared.extend_from_slice(&0xFFFFu16.to_le_bytes());
    let mut done = vec![0x7C, 4];
    done.extend_from_slice(&scroll.to_le_bytes());
    assert!(failed.contains(&cleared) && failed.contains(&done), "{failed:02x?}");
    let inventory = area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == 0).unwrap();
    assert!(inventory.items.iter().any(|i| i.guid == scroll));
}
