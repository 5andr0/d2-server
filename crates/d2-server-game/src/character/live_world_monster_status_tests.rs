//! Check the status a peer receives against damage to the same live target.

use super::{ConnectionId, LiveWorld, Peer, PeerIdentity, SEEDS, STATE_IN_GAME, WaypointTravel, native_roots, tour_player};
use crate::{
    item::{affix, drop::quality, generate::mode, item_save_replenish_tests::make_item, pickup::PAGE_INVENTORY},
    monster::{
        ai::UNIT_MONSTER,
        damage::Damage,
        defense::{DefenseHost, apply_defensive_reduction},
        live::{SpawnSpec, stat},
    },
};
use d2_gs::{
    d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c_frame_len},
    d2r::{self, Event},
};

const GUARDIAN: i32 = 102;
const FLAME_RIFT: u32 = 10_001;
const BLACK_CLEFT: u32 = 10_002;
const CONVICTION: u16 = 123;

#[derive(Debug, PartialEq, Eq)]
enum Update {
    Assign,
    Status(u8, u8),
    HirelingSpeeds(u8, u8),
    Remove,
}

fn updates(world: &mut LiveWorld, peer: Peer, guid: u32) -> Vec<Update> {
    let bytes = world.flush(peer, false).concat();
    let mut input = bytes.as_slice();
    let mut out = Vec::new();
    while let Some(&opcode) = input.first() {
        let len = match opcode {
            d2r::TERROR_ZONE
            | d2r::WARLOCK_STATE
            | d2r::WARLOCK_SKILL_SUCCESS
            | d2r::MONSTER_STATUS
            | d2r::HIRELING_SPEEDS => {
                let len = d2r::frame_len(input).unwrap().unwrap();
                match Event::decode(&input[..len]).unwrap() {
                    Event::MonsterStatus { unit_id, level, immunities } if unit_id == guid => {
                        out.push(Update::Status(level, immunities));
                    }
                    Event::HirelingSpeeds { unit_id, attack_speed, cast_speed } if unit_id == guid => {
                        out.push(Update::HirelingSpeeds(attack_speed, cast_speed));
                    }
                    _ => {}
                }
                len
            }
            _ => {
                let FrameLen::Complete(len) = s2c_frame_len(input) else { panic!("invalid frame {opcode:#x}") };
                match ServerMessage::decode(&input[..len]).unwrap() {
                    ServerMessage::AssignNpc(n) if n.unit_id == guid => out.push(Update::Assign),
                    ServerMessage::RemoveUnit(u) if u.unit_type == UNIT_MONSTER as u8 && u.unit_id == guid => {
                        out.push(Update::Remove);
                    }
                    _ => {}
                }
                len
            }
        };
        input = &input[len..];
    }
    out
}

/// Check both the damage amounts and the exact deltas, including unchanged observers.
fn check_frame(
    world: &mut LiveWorld,
    peers: [Peer; 2],
    target: u32,
    assigned: bool,
    previous: &mut [Option<u8>; 2],
    expected: [[i32; 2]; 2],
) {
    let frame = world.game.frame + 1;
    world.frame(frame, Default::default()).unwrap();
    let unit = &world.area.st.units[target as usize];
    let guid = unit.guid;
    let level = u8::try_from(unit.stat(stat::LEVEL)).unwrap();
    assert!(!unit.dead());
    for (index, peer) in peers.into_iter().enumerate() {
        let attacker = world.player_unit_id(index).unwrap();
        let mut hit = Damage { fire: 100, mag: 100, ..Default::default() };
        world.area.with_ctx(|ctx| {
            assert!(ctx.is_plain_monster(target));
            apply_defensive_reduction(ctx, attacker, target, &mut hit);
        });
        assert_eq!([hit.fire, hit.mag], expected[index], "frame {frame}, player {index}");
        let mask = (u8::from(hit.fire == 0) << 2) | (u8::from(hit.mag == 0) << 1);
        let mut want = Vec::new();
        if assigned {
            want.push(Update::Assign);
        }
        if assigned || previous[index] != Some(mask) {
            want.push(Update::Status(level, mask));
        }
        assert_eq!(updates(world, peer, guid), want, "frame {frame}, player {index}");
        previous[index] = Some(mask);
    }
}

#[test]
fn native_d2r_sunder_and_conviction_follow_combat_through_removal_and_reuse() {
    let peers = [1u16, 2].map(|id| Peer { identity: PeerIdentity(id), connection: ConnectionId(u64::from(id)) });
    for root in native_roots() {
        let mut world = LiveWorld::create_game(None, &root, true, 2, false, SEEDS[0]).unwrap();
        for (index, peer) in peers.into_iter().enumerate() {
            let (_, mut player) = tour_player(2);
            player.client.guid = 1 + index as u32;
            player.client.char_name = [b"Ember", b"Umber"][index].to_vec();
            player.client.level = 85;
            if index == 0 {
                player.client.class = 3;
                player.skills.push((i32::from(CONVICTION), 1));
            }
            world.admit(peer, player.client.clone(), &player, &[], None, &|_, _, _| Ok(())).unwrap();
            world.game.clients[index].connection_state = STATE_IN_GAME;
            let loot = world.area.st.loot.as_mut().unwrap();
            let (item_id, row) = [(FLAME_RIFT, 428), (BLACK_CLEFT, 432)][index];
            let mut charm = make_item(&loot.data.tables, item_id, b"cm3 ", mode::CONTAINER, PAGE_INVENTORY, 0);
            charm.quality = quality::UNIQUE;
            charm.file_index = row;
            charm.item_level = 85;
            affix::apply_affix_stats(&loot.data.tables, &mut charm, 3, None);
            loot.inventory(index).items.push(charm);
        }

        // Bring both players to the Cold Plains just before the next aura pulse.
        for frame in 1..=46 {
            if frame == 45 {
                for index in 0..2 {
                    world.finish_waypoint(index, WaypointTravel { level: 3, spawn_kind: 0 }).unwrap();
                }
            }
            world.frame(frame, Default::default()).unwrap();
            for peer in peers {
                world.flush(peer, false);
            }
        }
        let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
        let (_, _, other_room, _) = world.area.npc_player(1).unwrap();
        assert_eq!(world.room_level(room.unwrap() as usize), Some(3));
        assert_eq!(world.room_level(other_room.unwrap() as usize), Some(3));
        let guid = world.spawn_quest_monster(GUARDIAN, room, x + 3, y).unwrap();
        let unit = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap();
        assert_eq!((unit.class_id, unit.stat(39), unit.stat(37)), (GUARDIAN, 100, 100));
        let target = unit.id;
        let level = unit.stat(stat::LEVEL);
        let spawn = SpawnSpec {
            guid, room: unit.room.unwrap(), x: unit.pos.0, y: unit.pos.1,
            class: Some(GUARDIAN), seed: (3, 4), creation_level: None,
        };
        let mut previous = [None; 2];
        let carried = [[5, 0], [0, 5]];
        check_frame(&mut world, peers, target, true, &mut previous, carried);
        let pickup = ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id: FLAME_RIFT }).encode();
        let place = ClientMessage::ItemToBuffer(c2s::ItemToBuffer { item_id: FLAME_RIFT, x: 0, y: 0, page: 0 }).encode();
        world.apply(peers[0], &pickup);
        check_frame(&mut world, peers, target, false, &mut previous, [[0, 0], [0, 5]]);
        world.apply(peers[0], &place);
        check_frame(&mut world, peers, target, false, &mut previous, carried);

        // Both hits gain six fire damage. Only the second observer loses an immunity.
        let select = |skill| ClientMessage::SelectSkill(c2s::SelectSkill { skill, hand: 0, source: u32::MAX }).encode();
        world.apply(peers[0], &select(CONVICTION));
        check_frame(&mut world, peers, target, false, &mut previous, carried);
        let convicted = [[11, 0], [6, 5]];
        check_frame(&mut world, peers, target, false, &mut previous, convicted);
        world.apply(peers[0], &select(0));
        let states = &world.area.st.units[target as usize].states;
        let expiry = states.lists[states.by_state(28).unwrap()].timeout as u32;
        assert!(expiry > world.game.frame && expiry <= world.game.frame + 51);
        while world.game.frame + 1 < expiry {
            check_frame(&mut world, peers, target, false, &mut previous, convicted);
        }
        check_frame(&mut world, peers, target, false, &mut previous, carried);
        assert!(!world.area.st.units[target as usize].state(28));

        // Death leaves a visible corpse. Removal ends the assignment, even if a
        // replacement with the same GUID has the exact same level and masks.
        world.area.with_ctx(|ctx| ctx.kill_monster_by(target, None, false));
        world.frame(world.game.frame + 1, Default::default()).unwrap();
        assert!(world.area.st.units[target as usize].dead());
        for (index, peer) in peers.into_iter().enumerate() {
            assert!(updates(&mut world, peer, guid).is_empty());
            world.area.remove_monster_for(&mut world.game, index, target as usize);
        }
        world.area.free_server_unit(target);
        world.apply(peers[0], &pickup);
        world.frame(world.game.frame + 1, Default::default()).unwrap();
        let player = world.player_unit_id(0).unwrap();
        assert_eq!(world.area.st.units[player as usize].stat(189), 0);
        for peer in peers {
            assert_eq!(updates(&mut world, peer, guid), [Update::Remove]);
        }
        world.apply(peers[0], &place);
        let replacement = world.area.st.units.len() as u32;
        world.area.add_spawns(&world.game, &[spawn], 2);
        assert_eq!(world.area.st.units[replacement as usize].stat(stat::LEVEL), level);
        check_frame(&mut world, peers, replacement, true, &mut previous, carried);
    }
}

#[test]
fn native_d2r_hireling_speeds_broadcast_on_spawn_and_merc_equip_only() {
    use crate::item::generate::{PAGE_NONE, stat as istat};
    use crate::monster::live::combat::merc_load;
    use d2_save::save_header::SavedHireling;

    const IRON_WOLF: i32 = 359;
    const MERC_LEVEL: i32 = 50;
    const STAT_IAS: u32 = 93;
    const STAT_FCR: u32 = 105;

    let peers = [1u16, 2].map(|id| Peer { identity: PeerIdentity(id), connection: ConnectionId(u64::from(id)) });
    for root in native_roots() {
        let mut world = LiveWorld::create_game(None, &root, true, 2, false, SEEDS[0]).unwrap();
        let row = {
            let tables = world.area.st.combat.merc.tables.as_ref().expect("hireling tables");
            *(0..256)
                .filter_map(|id| tables.text(true, id, MERC_LEVEL))
                .find(|r| r.class_id == IRON_WOLF)
                .expect("Iron Wolf hireling row")
        };
        let experience = merc_load::base_experience(MERC_LEVEL, row.exp_per_lvl) as u32;
        for (index, peer) in peers.into_iter().enumerate() {
            let (_, mut player) = tour_player(2);
            player.client.guid = 1 + index as u32;
            player.client.char_name = [b"Owner".as_slice(), b"Watcher".as_slice()][index].to_vec();
            player.client.level = 85;
            if index == 0 {
                player.hireling = Some(SavedHireling {
                    seed: 0x2468,
                    name_index: 0,
                    hireling_id: row.id as u16,
                    experience,
                    dead: false,
                });
            }
            world.admit(peer, player.client.clone(), &player, &[], None, &|_, _, _| Ok(())).unwrap();
            world.game.clients[index].connection_state = STATE_IN_GAME;
        }

        // First frame reveals the hireling to both owner and watcher with regular 0xAC + 0xE3 + 0xE7.
        world.frame(1, Default::default()).unwrap();
        let (merc_guid, _, dead) = world.area.npc_hireling(0).expect("living Iron Wolf");
        assert!(!dead);
        for (index, peer) in peers.into_iter().enumerate() {
            let got = updates(&mut world, peer, merc_guid);
            let assign_pos = got.iter().position(|u| matches!(u, Update::Assign)).expect("0xAC assign");
            let speeds_pos = got
                .iter()
                .position(|u| matches!(u, Update::HirelingSpeeds(100, 100)))
                .unwrap_or_else(|| panic!("peer {index} missing initial HirelingSpeeds: {got:?}"));
            assert!(speeds_pos > assign_pos, "HirelingSpeeds must follow 0xAC: {got:?}");
        }

        // Put a sword (Crystal Sword) with +20 IAS (diminished = 17) and +35 FCR (diminished = 27)
        // onto client 0's cursor, then equip it onto the hireling via ClientMessage::DropPickupMercItem (0x61).
        let sword_speed = {
            let loot = world.area.st.loot.as_mut().unwrap();
            let guid = loot.create_item_unit().0;
            let mut sword = make_item(&loot.data.tables, guid, b"crs ", mode::CURSOR, PAGE_NONE, 0);
            sword.set(STAT_IAS, 20);
            sword.set(STAT_FCR, 35);
            let wsm = sword.stats.get(&(istat::ATTACKRATE << 16)).copied().unwrap_or(0);
            loot.inventory(0).items.push(sword);
            wsm
        };
        let expected_attack = (100 + sword_speed + 17) as u8;
        let equip = ClientMessage::DropPickupMercItem(c2s::DropPickupMercItem { body_loc: 0 }).encode();
        world.apply(peers[0], &equip);
        world.frame(2, Default::default()).unwrap();
        for (index, peer) in peers.into_iter().enumerate() {
            let got = updates(&mut world, peer, merc_guid);
            assert_eq!(
                got,
                vec![Update::HirelingSpeeds(expected_attack, 127)],
                "peer {index} should receive updated base speeds on merc equip"
            );
        }

        // Equipping a plain cap with no IAS/FCR/WSM change emits no HirelingSpeeds to either peer.
        {
            let loot = world.area.st.loot.as_mut().unwrap();
            let guid = loot.create_item_unit().0;
            let cap = make_item(&loot.data.tables, guid, b"cap ", mode::CURSOR, PAGE_NONE, 0);
            loot.inventory(0).items.push(cap);
        }
        world.apply(peers[0], &equip);
        world.frame(3, Default::default()).unwrap();
        for (index, peer) in peers.into_iter().enumerate() {
            let got = updates(&mut world, peer, merc_guid);
            assert!(got.is_empty(), "peer {index} should not get speeds on unchanged gear: {got:?}");
        }

        // Unequipping the sword (0x61 with empty cursor, body_loc 4 = RIGHT_ARM) restores (100, 100)
        // and broadcasts to both owner and watcher.
        let unequip = ClientMessage::DropPickupMercItem(c2s::DropPickupMercItem { body_loc: 4 }).encode();
        world.apply(peers[0], &unequip);
        world.frame(4, Default::default()).unwrap();
        for (index, peer) in peers.into_iter().enumerate() {
            let got = updates(&mut world, peer, merc_guid);
            assert_eq!(
                got,
                vec![Update::HirelingSpeeds(100, 100)],
                "peer {index} should receive restored base speeds on merc unequip"
            );
        }
    }
}
