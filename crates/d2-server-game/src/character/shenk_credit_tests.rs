//! Act V kill credit follows the player's current room and its outgoing links.

use super::super::{advance_walkers, prepare, relocate, room_change};
use super::{ConnectionId, LiveWorld, MoveCommand, Peer, PeerIdentity, Position, STATE_IN_GAME, admit_pair, player};
use crate::{
    monster::{
        ai::{UNIT_MONSTER, UnitId, mode},
        live::{combat::poison::PoisonEvent, stat},
    },
    path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK},
    preset_resources::act45::BLOODY_FOOTHILLS,
    quest::{Request, Spawn, UnitRef, int, qs, real, unit},
    world::{
        act45_live, free_coords,
        generated::{COMMITTED_MAP_SEED, HARROGATH, TOWN_LEVEL},
    },
};

const ACT_V: u8 = 4;

fn shenk(world: &mut LiveWorld) -> UnitId {
    let act = &mut world.acts[4].as_mut().unwrap().world;
    world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), ACT_V, |map| {
        for room in 0..act.rooms.len() {
            if act.rooms[room].level == BLOODY_FOOTHILLS {
                act.init_room_ex(map, room).unwrap();
            }
        }
    });
    world.with_frame_state(prepare).unwrap().unwrap();
    let st = &world.area.st;
    if let Some(boss) = st.units.iter().find(|u| u.kind == UNIT_MONSTER && st.combat.monskill.boss_no.get(&u.id) == Some(&0x2a)) {
        return boss.id;
    }

    // Some layouts need the superunique placed explicitly.
    let act = &mut world.acts[4].as_mut().unwrap().world;
    let local = act.rooms.iter().position(|r| r.level == BLOODY_FOOTHILLS).unwrap();
    let mut at = act.rooms[local].origin.map(|v| v * 5 + 20);
    let room = free_coords::with_neighbour_rooms(world.area.map(), Some(act.global_room(local)), &mut at, 2, 0x3c01, true).unwrap();
    let spawn = Spawn::SuperUnique { super_unique: 0x2a, room: Some(room as u32), x: at[0], y: at[1] };
    let boss = act45_live::spawn_world_unit(act, &mut world.area, &mut world.game, &spawn, &mut Vec::new(), &mut Vec::new()).unwrap();
    world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == boss.guid).unwrap().id
}

/// Find a clear walk across two generated rooms, leaving the boss in a third.
fn crossing(world: &LiveWorld, boss: usize) -> [(usize, [i32; 2]); 2] {
    let map = world.area.map();
    for (west, grid) in map.rooms.iter().enumerate() {
        if west == boss || world.room_level(west) != Some(BLOODY_FOOTHILLS) {
            continue;
        }
        let x = grid.x0 + grid.width;
        for y in grid.y0 + 2..grid.y0 + grid.height - 2 {
            let Some(east) = map.find_better_nearby_room(Some(west), x, y) else { continue };
            if east == boss || world.room_level(east) != Some(BLOODY_FOOTHILLS) {
                continue;
            }
            if (x - 3..=x + 2).all(|px| {
                let room = Some(if px < x { west } else { east });
                map.room_contains(room, px, y) && !map.block_player_type(room, px, y, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
            }) {
                return [(west, [x - 3, y]), (east, [x + 2, y])];
            }
        }
    }
    panic!("no clear Bloody Foothills crossing");
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn nihlathak_checks_the_witness_room_before_sharing_personalization_with_town() {
    use super::super::{STAT_HITPOINTS, STAT_LEVEL, STAT_MAXHP};
    use super::{quest_timer_tests::populate, shenk_larzuk_tests::load};
    use crate::{character::PreparedCharacterTables, data_source::DataSource, multi_peer::LiveDeparture};

    let data = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let empty = tables.empty_save("Ally", 0, true).unwrap();
    let stats = [(STAT_LEVEL, 32), (STAT_HITPOINTS, 1000 << 8), (STAT_MAXHP, 1000 << 8)];
    let bytes = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
    for near in [true, false] {
        let mut witness = player(1, b"Witness", 0);
        witness.act = ACT_V;
        witness.quest_record[usize::from(real::PRISON_OF_ICE)] = 1 << qs::COMPLETED;
        let (mut admission, mut ally) = load(&tables, "Ally", 2, &bytes, 0);
        ally.act = ACT_V;
        ally.quest_record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
        ally.quest_record[usize::from(real::PRISON_OF_ICE)] = (1 << qs::REWARD_AWAITS) | (1 << qs::FINISHED_PREVIOUS);
        let (mut world, [_, member]) = admit_pair(witness, ally, COMMITTED_MAP_SEED);
        for client in &mut world.game.clients {
            client.party_id = 1;
        }
        populate(&mut world, ACT_V, BLOODY_FOOTHILLS);
        let [(west, at), (east, [x, y])] = crossing(&world, usize::MAX);
        world.with_frame_state(|s, a, g| relocate(s, a, g, 0, west, at)).unwrap().unwrap();
        world.with_frame_state(|s, a, g| room_change(s, a, g, 0)).unwrap().unwrap();
        world.area.sync_players_in(&world.game);
        let act = &mut world.acts[4].as_mut().unwrap().world;
        let spawn = Spawn::SuperUnique { super_unique: 0x3c, room: Some(east as u32), x, y };
        let boss = act45_live::spawn_world_unit(act, &mut world.area, &mut world.game, &spawn, &mut Vec::new(), &mut Vec::new()).unwrap();
        let room = boss.room.unwrap();
        let q = world.area.quests_mut().unwrap();
        assert_eq!(q.players[0].room, Some(west as u32));
        assert_ne!(west as u32, room);
        assert_eq!(q.players[1].level, Some(HARROGATH));
        assert!(q.players.iter().all(|p| p.party == 1));
        // Isolate the two lookup directions without changing the map or visibility.
        q.adjacent_rooms.insert(west as u32, if near { vec![room] } else { vec![] });
        q.adjacent_rooms.insert(room, if near { vec![] } else { vec![west as u32] });
        let town = q.players[1].room.unwrap();
        q.adjacent_rooms.get_mut(&town).unwrap().retain(|&r| r != room);
        assert!(world.area.kill_scripted(boss.guid, 0));
        let q = world.area.quests().unwrap();
        for p in 0..2 {
            assert_eq!(q.qget(p, real::BETRAYAL, qs::REWARD_AWAITS), near);
            assert_eq!(q.qget(p, real::BETRAYAL, qs::JUST_COMPLETED), near);
            assert_eq!(q.qget(p, real::BETRAYAL, qs::CANNOT_COMPLETE), !near);
        }
        world.depart(member, LiveDeparture::Left);
        admission.set_live_save(world.save_state(member));
        let saved = admission.network_save().unwrap().unwrap();
        let (_, reloaded) = load(&tables, "Ally", 2, &saved, 0);
        assert_eq!(crate::quest::get(&reloaded.quest_record, real::BETRAYAL, qs::REWARD_AWAITS), near);
    }
}

fn encounter(near_start: bool) -> (LiveWorld, Peer, UnitId, usize, [i32; 2]) {
    let mut walker = player(1, b"Walker", 0);
    let mut ally = player(2, b"Ally", 0);
    walker.act = ACT_V;
    ally.act = ACT_V;
    let (mut world, [peer, _]) = admit_pair(walker, ally, COMMITTED_MAP_SEED);
    let observer = player(3, b"Observer", 0);
    let third = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    world.admit(third, observer.client.clone(), &observer, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[2].connection_state = STATE_IN_GAME;
    for client in &mut world.game.clients {
        client.party_id = 1;
    }
    let boss = shenk(&mut world);
    let victim = &world.area.st.units[boss as usize];
    let shenk = UnitRef { unit_type: unit::MONSTER, guid: victim.guid };
    let room = victim.room.unwrap();
    assert_eq!(world.room_level(room as usize), Some(BLOODY_FOOTHILLS));
    let [far, near] = crossing(&world, room as usize);
    let ((start, at), (end, target)) = if near_start { (near, far) } else { (far, near) };
    world.with_frame_state(|state, area, game| relocate(state, area, game, 0, start, at)).unwrap().unwrap();
    world.with_frame_state(|state, area, game| room_change(state, area, game, 0)).unwrap().unwrap();
    world.area.sync_players_in(&world.game);
    assert_eq!(world.game.clients[0].room, Some(start as u32));

    // Only the player's side can establish proximity. Make the reverse lookup
    // give the opposite answer without changing collision or client visibility.
    let q = world.area.quests_mut().unwrap();
    assert!(q.attached[&shenk].contains(&int::SIEGE));
    assert_eq!(q.players[0].room, Some(start as u32));
    assert_eq!(q.players[1].level, Some(HARROGATH));
    assert_eq!(q.players[2].level, Some(TOWN_LEVEL));
    assert!(q.players.iter().all(|p| p.party == 1));
    q.adjacent_rooms.insert(near.0 as u32, vec![room]);
    q.adjacent_rooms.insert(far.0 as u32, vec![]);
    q.adjacent_rooms.insert(room, vec![far.0 as u32]);
    for p in &q.players[1..] {
        q.adjacent_rooms.get_mut(&p.room.unwrap()).unwrap().retain(|&r| r != room);
    }
    (world, peer, boss, end, target)
}

fn check_credit(world: &LiveWorld, boss: UnitId, earned: bool) {
    let q = world.area.quests().unwrap();
    assert_eq!(q.quest(int::SIEGE).sp.a5q1.shenk_room, world.area.st.units[boss as usize].room);
    assert!(q.game_flag(real::SIEGE, qs::JUST_COMPLETED));
    for (client, credit) in [earned, earned, false].into_iter().enumerate() {
        let p = q.player_by_client(client).unwrap();
        assert_eq!(q.qget(p, real::SIEGE, qs::REWARD_AWAITS), credit, "client {client}");
        assert_eq!(q.qget(p, real::SIEGE, qs::JUST_COMPLETED), credit, "client {client}");
        assert_eq!(q.qget(p, real::SIEGE, qs::CANNOT_COMPLETE), !credit, "client {client}");
        let sound = Request::Sound { client, sound: 0x50, only_self: true };
        assert_eq!(q.requests.iter().filter(|r| **r == sound).count(), usize::from(credit), "client {client}");
    }
}

fn walk_then_kill(entering: bool) {
    let (mut world, peer, boss, end, [x, y]) = encounter(!entering);
    let visible = |world: &LiveWorld| {
        let client = &world.game.clients[0];
        (client.room, client.adjacent_rooms.clone())
    };
    let before = visible(&world);
    world.apply(peer, &MoveCommand::Walk(Position { x: x as u16, y: y as u16 }).encode());
    // Stop at the first step across the border, before the client update.
    for _ in 0..24 {
        world.with_frame_state(advance_walkers).unwrap().unwrap();
        world.area.sync_players_in(&world.game);
        if world.slots[0].as_ref().unwrap().walker.path.room == Some(end) {
            break;
        }
    }
    let path = &world.slots[0].as_ref().unwrap().walker.path;
    assert_eq!(path.room, Some(end));
    let guid = world.area.st.units[boss as usize].guid;
    assert!(world.area.kill_scripted(guid, 0));
    assert_eq!(visible(&world), before);
    let current = world.game.clients[0].current_unit_room();
    let unit = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap();
    let quest = &world.area.quests().unwrap().players[0];
    assert_eq!([current, unit.room, quest.room], [Some(end as u32); 3], "client, area and quest rooms at death, visible {:?}", before.0);
    check_credit(&world, boss, entering);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn shenk_credits_a_walker_entering_a_near_room_before_visibility_updates() {
    walk_then_kill(true);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn shenk_locks_out_a_walker_leaving_a_near_room_before_visibility_updates() {
    walk_then_kill(false);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn shenk_credits_witnesses_when_the_poison_source_has_been_freed() {
    let (mut world, _, boss, _, _) = encounter(true);
    let source = world.area.st.units.iter().find(|u| {
        u.kind == UNIT_MONSTER && u.id != boss && u.room.is_some_and(|r| world.room_level(r as usize) == Some(BLOODY_FOOTHILLS))
    }).unwrap().id;
    world.area.with_ctx(|ctx| {
        ctx.um(boss).set(stat::HITPOINTS, 256);
        ctx.um(boss).set(stat::HPREGEN, 0);
        ctx.apply_poison(Some(source), 256, 10, boss);
        ctx.free_unit(source);
        ctx.regen_and_poison_decreaser(boss);
    });
    let combat = &world.area.st.combat;
    assert!(matches!(combat.summon.poison_log.last(), Some(PoisonEvent::Kill { victim, killer: None, .. }) if *victim == boss));
    assert_eq!(world.area.st.units[boss as usize].mode, mode::DEATH);
    assert!(combat.death.arena_kills.is_empty());
    check_credit(&world, boss, true);
}
