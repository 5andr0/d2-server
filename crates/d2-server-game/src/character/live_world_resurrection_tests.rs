//! Resurrection changes the unit's room during command dispatch. The client's subscriptions
//! follow at the next room update, after the missile pass.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};

use super::super::{EVENT_LEFT, itemtail_tests::messages, relocate};
use super::{
    ConnectionId, LiveWorld, MoveCommand, Peer, PeerIdentity, STATE_IN_GAME, admit_pair, moving, player,
    pmode, start_run, step, two_players,
};
use crate::{
    monster::ai::STATE_UNINTERRUPTABLE,
    monster::live::combat::{MissileEvent, Retire, missile_extra::ExtraMissileEvent},
    quest::a1q4::MISSILE_CAIRNSTONES,
    world::generated::{COMMITTED_MAP_SEED, LUT_GHOLEIN, TOWN_LEVEL},
};

fn resurrect() -> Vec<u8> {
    ClientMessage::Move(MoveCommand::Resurrect).encode()
}

fn die(world: &mut LiveWorld, seat: usize) -> u32 {
    let unit = world.player_unit_id(seat).unwrap();
    world.area.player_death(unit);
    world.area.sync_players_out(&mut world.game);
    assert!(world.game.clients[seat].unit.unwrap().dead);
    world.game.clients[seat].corpses[0]
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn player_clicks_check_trade_during_death_but_only_try_recovery_in_dead_mode() {
    let (mut world, [other, _]) = two_players();
    let guid = world.game.clients[1].guid;
    *world.area.player_mode_mut(1).unwrap() = pmode::DEATH;
    world.area.interact(&mut world.game, 0, 0, guid, false);
    assert_eq!(std::mem::take(&mut world.area.trade_starts), [(0, guid)]);

    let body = die(&mut world, 1);
    assert_ne!(body, guid);
    world.area.interact(&mut world.game, 0, 0, guid, false);
    assert!(world.area.trade_starts.is_empty());
    let click = ClientMessage::Interact(c2s::Interact { unit_type: 0, unit_id: guid }).encode();
    world.apply(other, &click);
    assert_eq!(world.interaction_target(0), None);
    assert_eq!(world.interaction_target(1), None);
    assert_eq!(world.game.clients[1].corpses, [body]);

    // A player interaction on either side still invokes the trade checks.
    for seat in [0, 1] {
        let partner = world.game.clients[1 - seat].guid;
        world.area.st.loot.as_mut().unwrap().inventory(seat).interact = Some((0, partner));
        world.area.interact(&mut world.game, 0, 0, guid, false);
        assert_eq!(std::mem::take(&mut world.area.trade_starts), [(0, guid)]);
        world.area.st.loot.as_mut().unwrap().inventory(seat).interact = None;
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn lethal_hit_centers_the_live_path_before_the_body_is_created() {
    use crate::{monster::damage::Damage, world::object_ops::BARREL_CLASS};

    let (mut world, [owner, _]) = two_players();
    world.host_init_level(0, 3, 0).unwrap();
    step(&mut world);
    start_run(&mut world, owner, 0);
    step(&mut world);
    let before = world.slots[0].as_ref().unwrap().walker.path.clone();
    let center = before.subtile().map(|v| (u32::from(v) << 16) + 0x8000);
    assert_ne!(before.fixed, center);
    assert_ne!(before.velocity_xy, [0; 2]);

    let player = world.player_unit_id(0).unwrap();
    let mut lethal = Damage { phys: 500 << 8, ..Damage::default() };
    world.area.with_ctx(|ctx| ctx.apply_object_counter_attack(BARREL_CLASS, player, &mut lethal));
    world.area.sync_players_out(&mut world.game);
    step(&mut world);
    assert_eq!(world.area.st.units[player as usize].mode, pmode::DEATH);
    assert!(world.game.clients[0].corpses.is_empty());
    let walker = &world.slots[0].as_ref().unwrap().walker;
    assert!(walker.moving.is_none());
    assert_eq!(walker.path.fixed, center);
    assert_eq!(walker.path.target, before.target);
    assert_eq!(walker.path.velocity_xy, before.velocity_xy);
    assert_eq!(walker.path.points, before.points);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn resistance_scroll_lists_expire_on_death_and_return_only_on_rejoin() {
    use crate::{
        item::{generate::mode, item_save_replenish_tests::make_item, pickup::PAGE_INVENTORY},
        quest::{get, qs, real},
    };

    let join = |record| {
        let mut hero = player(1, b"Winter", 0);
        hero.difficulty = 1;
        hero.client.other_scroll_bonus = 10;
        hero.quest_record = record;
        let mut ally = player(2, b"Ally", 0);
        ally.difficulty = 1;
        admit_pair(hero, ally, COMMITTED_MAP_SEED)
    };
    let mut record = [0; 48];
    record[usize::from(real::PRISON_OF_ICE)] = 1 << qs::STEP8;
    let (mut world, [owner, _]) = join(record);
    let resistances = |world: &LiveWorld| {
        let unit = &world.area.st.units[world.player_unit_id(0).unwrap() as usize];
        [39, 41, 43, 45].map(|stat| unit.stat(stat))
    };
    assert_eq!(resistances(&world), [10; 4]);
    let loot = world.area.st.loot.as_mut().unwrap();
    let (guid, _, _) = loot.create_item_unit();
    let scroll = make_item(&loot.data.tables, guid, b"tr2 ", mode::CONTAINER, PAGE_INVENTORY, 0);
    loot.inventory(0).items.push(scroll);
    let position = world.slots[0].as_ref().unwrap().walker.path.subtile().map(i32::from);
    world.use_stored_item(0, guid, position).unwrap();
    assert_eq!(resistances(&world), [30; 4]);
    world.host_init_level(0, 3, 0).unwrap();
    step(&mut world);
    die(&mut world, 0);
    assert_eq!(resistances(&world), [0; 4]);
    world.apply(owner, &resurrect());
    step(&mut world);
    assert!(!world.game.clients[0].unit.unwrap().dead);
    assert_eq!(resistances(&world), [0; 4]);
    let (difficulty, record) = world.save_state(owner).quests.unwrap();
    assert_eq!(difficulty, 1);
    assert!(get(&record, real::PRISON_OF_ICE, qs::STEP7));
    drop(world);
    let (rejoined, _) = join(record);
    assert_eq!(resistances(&rejoined), [20; 4]);
}

fn hands(sent: &[ServerMessage]) -> Vec<(u8, u16, u32)> {
    sent.iter().filter_map(|m| match m {
        ServerMessage::SetSkill(s) if s.unit_type == 0 && s.unit_id == 1 => Some((s.hand, s.skill, s.owner_id)),
        _ => None,
    }).collect()
}

fn removals(sent: &[ServerMessage], guid: u32) -> usize {
    sent.iter().filter(|m| matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 0 && u.unit_id == guid)).count()
}

fn reassignments(sent: &[ServerMessage]) -> Vec<(u16, u16, u8)> {
    sent.iter().filter_map(|m| match m {
        ServerMessage::Reassign(r) if r.unit_type == 0 && r.unit_id == 1 => Some((r.x, r.y, r.reassign)),
        _ => None,
    }).collect()
}

fn check_resurrection_state(world: &LiveWorld, sent: &[ServerMessage], expect_clear: bool) {
    use d2_gs::unit_states::{StateMessage, decode_state_message};

    let state = STATE_UNINTERRUPTABLE as u8;
    let mut reassigned = false;
    let mut clears = 0;
    for message in sent {
        match message {
            ServerMessage::Reassign(r) if r.unit_type == 0 && r.unit_id == 1 => reassigned = true,
            ServerMessage::EndState(s) if (s.unit_type, s.unit_id, s.state) == (0, 1, state) => {
                assert!(reassigned, "state cleared before reassignment");
                clears += 1;
            }
            ServerMessage::DelayedState(s) if s.unit_type == 0 && s.unit_id == 1 => assert_ne!(s.state, state),
            ServerMessage::SetState(s) if s.unit_type == 0 && s.unit_id == 1 => assert_ne!(s.state, state),
            ServerMessage::AddState(s) if s.unit_type == 0 && s.unit_id == 1 => {
                let width = |id| crate::monster::states::send_width(&world.area.st.rules.states, id);
                let (StateMessage::All { states, .. }, _) = decode_state_message(&message.encode(), width).unwrap()
                    else { panic!("expected state snapshot") };
                assert!(!states.iter().any(|(id, _)| *id == state));
            }
            _ => {}
        }
    }
    assert_eq!(clears, usize::from(expect_clear));
}

// Put the town witness at the next group-zero marker without advancing the town seed.
fn watch_town_start(world: &mut LiveWorld, seat: usize) {
    let town = &world.act_slot(world.client_act(seat)).world;
    let starts: Vec<_> = town.town_spawn_points().iter().filter(|p| (0..=4).contains(&p.spawn_type)).collect();
    // Towns without a matching group use the first registered marker without a draw.
    let tile = if starts.is_empty() {
        town.town_spawn_points().first().expect("town spawn marker").tile
    } else {
        starts[town.town_level_seed.clone().draw_below(starts.len() as i32) as usize].tile
    };
    let room = town.global_room(town.town_room_of_tile(tile).unwrap());
    world.with_frame_state(|s, a, g| relocate(s, a, g, seat, room, tile.map(|v| v * 5 + 3))).unwrap().unwrap();
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dry_hills_death_returns_to_lut_gholein_and_leaves_the_body_in_view() {
    let mut hero = player(1, b"Mage", 0);
    hero.act = 1;
    hero.client.class = 1;
    hero.skills = vec![(36, 1), (38, 1)];
    let vitals = hero.client.unit.as_mut().unwrap();
    vitals.max_mana = 30 << 8;
    vitals.max_stamina = 70 << 8;
    let (mut world, [owner, camp]) = admit_pair(hero, player(2, b"Camp", 0), COMMITTED_MAP_SEED);
    let [observer, resident] = [(3u16, b"Desert"), (4, b"Harbor")].map(|(id, name)| {
        let peer = Peer { identity: PeerIdentity(id), connection: ConnectionId(u64::from(id)) };
        let mut witness = player(u32::from(id), name, 0);
        witness.act = 1;
        world.admit(peer, witness.client.clone(), &witness, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients.last_mut().unwrap().connection_state = STATE_IN_GAME;
        peer
    });
    step(&mut world);
    world.host_init_level(0, 42, 0).unwrap();
    let id = world.player_unit_id(0).unwrap();
    let unit = &world.area.st.units[id as usize];
    let (field, (x, y)) = (unit.room.unwrap(), unit.pos);
    assert_eq!(world.room_level(field as usize), Some(42));
    world.with_frame_state(|s, a, g| relocate(s, a, g, 2, field as usize, [x, y])).unwrap().unwrap();
    watch_town_start(&mut world, 3);
    step(&mut world);
    for (hand, skill) in [(0x8000, 36), (0, 38)] {
        world.apply(owner, &ClientMessage::SelectSkill(c2s::SelectSkill { skill, hand, source: u32::MAX }).encode());
    }
    let selected = [(1, 36, u32::MAX), (0, 38, u32::MAX)];
    assert_eq!(hands(&messages(&mut world, owner)), selected);
    let body = die(&mut world, 0);
    step(&mut world);
    for peer in [owner, observer] {
        assert!(messages(&mut world, peer).iter().any(|m| matches!(m, ServerMessage::CreatePlayer(p) if p.unit_id == body)));
    }
    world.flush(camp, false);
    world.flush(resident, false);
    assert_eq!(world.take_death_saves(), [owner]);

    world.apply(owner, &resurrect());
    let client = &world.game.clients[0];
    let town = client.unit_room.unwrap();
    let live = &world.area.st.units[id as usize];
    assert_eq!(client.room, Some(field));
    assert_eq!(world.room_level(town as usize), Some(LUT_GHOLEIN));
    assert_eq!((live.room, live.mode), (Some(town), pmode::TOWN_NEUTRAL));
    assert!(!live.state(STATE_UNINTERRUPTABLE));
    assert_eq!(world.slots[0].as_ref().unwrap().walker.path.room, Some(town as usize));
    let vitals = client.unit.unwrap();
    assert!(!vitals.dead);
    assert_eq!((vitals.hitpoints, vitals.mana, vitals.stamina), (vitals.max_life, vitals.max_mana, vitals.max_stamina));
    assert_eq!(live.pos, (vitals.position.0 as i32, vitals.position.1 as i32));
    let landing = (live.pos.0 as u16, live.pos.1 as u16, 1);
    assert!(world.area.st.combat.death.town_warps.is_empty());
    assert!(!world.travel_pending(0));
    let immediate = messages(&mut world, owner);
    assert!(matches!(immediate.as_slice(), [
        ServerMessage::StatWord(life), ServerMessage::StatWord(mana), ServerMessage::StatWord(stamina),
        ServerMessage::RoomAdd(room), ServerMessage::SetSkill(_), ServerMessage::SetSkill(_), ..
    ] if (life.stat, mana.stat, stamina.stat, i32::from(room.area)) == (6, 8, 10, LUT_GHOLEIN)), "{immediate:?}");
    assert_eq!(hands(&immediate), selected);
    assert!(reassignments(&immediate).is_empty());
    let mut field_view = messages(&mut world, observer);
    assert_eq!(removals(&field_view, 1), 1);
    let mut town_view = messages(&mut world, resident);
    assert!(town_view.iter().any(|m| matches!(m, ServerMessage::CreatePlayer(p) if p.unit_id == 1 && (p.x, p.y) == (landing.0, landing.1))));
    assert!(reassignments(&town_view).is_empty());
    world.apply(owner, &resurrect());
    step(&mut world);
    let update = messages(&mut world, owner);
    field_view.extend(messages(&mut world, observer));
    town_view.extend(messages(&mut world, resident));
    let camp_view = messages(&mut world, camp);
    assert_eq!(reassignments(&update), [landing]);
    assert_eq!(reassignments(&town_view), [landing]);
    for view in [&update, &town_view] {
        check_resurrection_state(&world, view, true);
    }
    for view in [&immediate, &field_view, &camp_view] {
        check_resurrection_state(&world, view, false);
    }
    assert!(hands(&town_view).is_empty());
    assert!(hands(&update).is_empty());
    assert_eq!(removals(&update, body), 1);
    assert_eq!(removals(&field_view, 1), 1);
    assert_eq!(removals(&field_view, body), 0);
    for view in [&field_view, &camp_view] {
        assert!(hands(view).is_empty() && reassignments(view).is_empty());
    }
    for view in [&immediate, &update, &field_view, &town_view, &camp_view] {
        assert!(!view.iter().any(|m| matches!(m, ServerMessage::LoadAct(_))));
    }
    assert_eq!(world.game.clients[0].room, Some(town));
    assert_eq!(world.game.clients[0].corpses, [body]);
    assert_eq!(world.room_level(world.game.clients[1].room.unwrap() as usize), Some(TOWN_LEVEL));
    let corpse = &world.area.st.combat.corpses[0];
    assert_eq!((corpse.guid, corpse.room, corpse.pos), (body, Some(field), (x, y)));
    assert!(corpse.was_visible_to(2) && !corpse.was_visible_to(0));
    step(&mut world);
    for peer in [owner, resident] {
        let next = messages(&mut world, peer);
        check_resurrection_state(&world, &next, false);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sync_after_resurrection_reassigns_owner_and_town_witness_at_the_updated_position() {
    use crate::world::generated::{HARROGATH, KURAST_DOCKTOWN, PANDEMONIUM_FORTRESS};

    for (act, field, town) in [(1, 42, LUT_GHOLEIN), (2, 78, KURAST_DOCKTOWN), (3, 106, PANDEMONIUM_FORTRESS), (4, 112, HARROGATH)] {
        let mut hero = player(1, b"Hero", 0);
        let mut witness = player(2, b"Witness", 0);
        hero.act = act;
        witness.act = act;
        let (mut world, [owner, resident]) = admit_pair(hero, witness, COMMITTED_MAP_SEED);
        world.host_init_level(0, field, 0xd).unwrap();
        watch_town_start(&mut world, 1);
        step(&mut world);
        // A room transition consumes the pending destination before the next command.
        let client = &world.game.clients[0];
        assert_eq!(client.unit_room, None);
        assert_eq!(world.room_level(client.room.unwrap() as usize), Some(field), "act {act}");
        die(&mut world, 0);
        step(&mut world);
        for peer in [owner, resident] {
            world.flush(peer, false);
        }

        world.apply(owner, &resurrect());
        let path = &world.slots[0].as_ref().unwrap().walker.path;
        let room = path.room;
        let [x, y] = path.subtile().map(i32::from);
        assert_eq!(world.room_level(room.unwrap()), Some(town));
        assert!(messages(&mut world, resident).iter().any(|m| matches!(m,
            ServerMessage::CreatePlayer(p) if p.unit_id == 1 && (i32::from(p.x), i32::from(p.y)) == (x, y))));

        // Keep the sync probe in view and independent of wandering town units.
        let (dx, dy) = [(1, 0), (-1, 0), (0, 1), (0, -1)].into_iter().find(|&(dx, dy)| {
            let Some(dest) = world.area.map().find_better_nearby_room(room, x + 16 * dx, y + 16 * dy) else { return false };
            world.room_level(dest) == Some(town) && world.game.clients[1].adjacent_rooms.contains(&(dest as u32))
        }).expect("visible town lane");
        for d in 1..=16 {
            world.area.map_mut().remove_width(room, x + d * dx, y + d * dy, 3, super::super::RELOCATE_MASK);
        }
        let point = super::Position { x: (x + 16 * dx) as u16, y: (y + 16 * dy) as u16 };
        world.apply(owner, &MoveCommand::UpdatePlayerPos(point).encode());
        assert_eq!(world.slots[0].as_ref().unwrap().walker.path.subtile(), [point.x, point.y]);
        for peer in [owner, resident] {
            assert!(reassignments(&messages(&mut world, peer)).is_empty());
        }
        step(&mut world);
        for peer in [owner, resident] {
            let sent = messages(&mut world, peer);
            assert_eq!(reassignments(&sent), [(point.x, point.y, 1)], "town {town}, {peer:?}");
            check_resurrection_state(&world, &sent, true);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn resurrection_on_the_portal_frame_stops_only_the_returned_owners_controller() {
    let (mut world, [owner, other]) = two_players();
    for seat in 0..2 {
        world.host_init_level(seat, 3, 0).unwrap();
    }
    step(&mut world);
    let row = world.area.st.combat.rules.as_ref().unwrap().missiles[MISSILE_CAIRNSTONES as usize];
    let before_trigger = row.range + row.lev_range - (row.param[4] + row.param[0]);
    assert!(before_trigger > 0);
    let [first, second] = [0, 1].map(|seat| world.player_unit_id(seat).unwrap());
    let [cancelled, retained] = [first, second].map(|id| {
        let at = world.area.st.units[id as usize].pos;
        world.area.with_ctx(|ctx| ctx.launch_cairn_stones(id, at)).unwrap().0
    });
    for seat in 0..2 {
        die(&mut world, seat);
    }
    for _ in 0..before_trigger {
        step(&mut world);
    }
    for guid in [cancelled, retained] {
        assert_eq!(world.area.st.combat.missile_target_xy(guid), Some((0, 0)));
    }
    for peer in [owner, other] {
        world.flush(peer, false);
    }
    let mut malformed = resurrect();
    malformed.push(0);
    world.apply(other, &malformed);
    world.apply(owner, &resurrect());
    let sent = messages(&mut world, owner);
    assert_eq!(hands(&sent), [(1, 0, u32::MAX), (0, 0, u32::MAX)]);
    assert!(hands(&messages(&mut world, other)).is_empty());
    assert_eq!(world.area.st.units[second as usize].mode, pmode::DEAD);
    assert!(world.is_town_room(world.area.st.units[first as usize].room.unwrap() as usize));
    step(&mut world);
    let combat = &world.area.st.combat;
    assert!(combat.events.iter().any(|e| matches!(e, MissileEvent::Retire { guid, why: Retire::Town, .. } if *guid == cancelled)));
    assert!(combat.missile_target_xy(cancelled).is_none());
    let portals: Vec<_> = combat.extra.log.iter().filter_map(|e| match e {
        ExtraMissileEvent::SpawnPortal { frame, owner, level, .. } => Some((*frame, *owner, *level)),
        _ => None,
    }).collect();
    assert_eq!(portals, [(world.game.frame, second, 38)]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn invalid_commands_leave_movement_and_death_work_alone_and_hardcore_disconnects_once() {
    let (mut world, [owner, other]) = two_players();
    let command = resurrect();
    start_run(&mut world, owner, 0);
    world.apply(owner, &command);
    assert!(moving(&world, 0).is_some());
    let first = world.player_unit_id(0).unwrap();
    let second = world.player_unit_id(1).unwrap();
    die(&mut world, 0);
    die(&mut world, 1);
    world.game.clients[1].hardcore = true;
    let mut malformed = command.clone();
    malformed.push(0);
    for peer in [owner, other] {
        world.apply(peer, &malformed);
    }
    assert!(world.take_disconnect_requests().is_empty());
    assert!(moving(&world, 0).is_some());
    world.apply(other, &command);
    world.apply(other, &command);
    assert_eq!(world.take_disconnect_requests(), [(other, EVENT_LEFT)]);
    assert_eq!(world.area.st.units[second as usize].mode, pmode::DEAD);
    let pending = world.area.st.combat.direct.clone();
    world.area.st.combat.death.town_warps.push((second, TOWN_LEVEL));
    world.area.st.combat.death.arena_kills.push((first, second));
    world.apply(owner, &command);
    assert!(moving(&world, 0).is_none());
    assert_eq!(world.area.st.combat.direct, pending);
    let death = &world.area.st.combat.death;
    assert_eq!(death.saves, [first, second]);
    assert_eq!(death.town_warps, [(second, TOWN_LEVEL)]);
    assert_eq!(death.arena_kills, [(first, second)]);
}
