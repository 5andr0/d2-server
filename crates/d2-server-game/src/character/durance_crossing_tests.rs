//! The bridge opens for the game. The gate checks each traveler's Guardian record.

use d2_gs::{
    d2gs::Position,
    d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c},
    movement::MoveCommand,
};

use super::super::{itemtail_tests::messages, prepare, relocate, room_change};
use super::{LiveWorld, Peer, STATE_IN_GAME, admit_pair, player, step, walk_pos};
use crate::{
    egress::frame::STATE_CHANGING_ACT,
    item::{generate::mode, item_save_replenish_tests::make_item, pickup::PAGE_INVENTORY},
    monster::ai::UNIT_MONSTER,
    multi_peer::{ConnectionId, PeerIdentity},
    path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK},
    quest::{Request, UnitRef, get, int, qs, real, unit},
    world::{
        generated::{COMMITTED_MAP_SEED, PANDEMONIUM_FORTRESS},
        object_ops::{check_waypoint, operate},
    },
};

const ACT_III: u8 = 2;
const ACT_IV: u8 = 3;
const DURANCE: i32 = 102;
const FORTRESS_WAYPOINT: u8 = 27;

fn durance() -> (LiveWorld, [Peer; 2]) {
    let mut hero = player(1, b"Hero", 0);
    let mut witness = player(2, b"Witness", 0);
    for p in [&mut hero, &mut witness] {
        p.act = ACT_III;
        p.client.level = 25;
        // Keep incidental hits from interrupting the walk across the deck.
        let vitals = p.client.unit.as_mut().unwrap();
        vitals.hitpoints = 1000 << 8;
        vitals.max_life = vitals.hitpoints;
    }
    let (mut world, peers) = admit_pair(hero, witness, COMMITTED_MAP_SEED);
    let act = &mut world.acts[usize::from(ACT_III)].as_mut().unwrap().world;
    world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), ACT_III, |map| {
        for room in 0..act.rooms.len() {
            if act.rooms[room].level == DURANCE {
                act.init_room_ex(map, room).unwrap();
            }
        }
    });
    world.with_frame_state(prepare).unwrap().unwrap();
    (world, peers)
}

fn check_travel(world: &mut LiveWorld, peers: [Peer; 2], arrived: [bool; 2]) {
    for (client, peer) in peers.into_iter().enumerate() {
        let there = arrived[client];
        let level = if there { PANDEMONIUM_FORTRESS } else { DURANCE };
        let act = if there { ACT_IV } else { ACT_III };
        let room = world.game.clients[client].room.unwrap() as usize;
        assert_eq!(world.room_level(room), Some(level));
        assert_eq!(world.client_act(client), act);
        let q = world.area.quests().unwrap();
        let p = q.player_by_client(client).unwrap();
        assert_eq!(q.players[p].level, Some(level));
        assert!(q.qget(p, real::GUARDIAN, qs::COMPLETED));
        assert_eq!(q.qget(p, real::ABLE_ACT4, qs::COMPLETED), there);
        let (difficulty, words) = world.save_state(peer).waypoints.unwrap();
        assert_eq!(difficulty, 0);
        assert_eq!(check_waypoint(&words, FORTRESS_WAYPOINT), there);
        assert_eq!(world.act_slot(act).world.waypoints(client), Some(&words));
    }
}

fn check_save(world: &mut LiveWorld, peer: Peer, act: u8, unlocked: bool) {
    let save = world.save_state(peer);
    let (difficulty, record) = save.quests.unwrap();
    assert_eq!(difficulty, 0);
    assert_eq!(get(&record, real::GUARDIAN, qs::COMPLETED), unlocked);
    assert_eq!(get(&record, real::ABLE_ACT4, qs::COMPLETED), unlocked);
    let (difficulty, words) = save.waypoints.unwrap();
    assert_eq!(difficulty, 0);
    assert_eq!(check_waypoint(&words, FORTRESS_WAYPOINT), unlocked);
    assert_eq!(save.act, Some(act));
}

fn cross_and_enter(world: &mut LiveWorld, peers: [Peer; 2], client: usize, gate: u32, landing: Position) {
    use ServerMessage::{Cinematic, ItemOwned, LoadAct, LoadComplete, QuestInfo, RoomAdd, UnloadComplete};

    let peer = peers[client];
    world.apply(peer, &MoveCommand::Walk(landing).encode());
    let goal = (u32::from(landing.x), u32::from(landing.y));
    for _ in 0..100 {
        step(world);
        if walk_pos(world, client) == goal {
            break;
        }
    }
    assert_eq!(walk_pos(world, client), goal, "client {client} must walk across the bridge");
    for recipient in peers {
        world.flush(recipient, false);
    }
    // A traveler who missed the Orb credit can still be carrying relics. Store them in
    // reverse order so inventory iteration cannot stand in for the gate's removal order.
    let owner = world.game.clients[client].guid;
    let ids = [7101, 7102, 7103].map(|id| id + client as u32 * 10);
    let loot = world.area.st.loot.as_mut().unwrap();
    for (x, (id, code)) in ids.into_iter().zip([b"qey ", b"qhr ", b"qbr "]).enumerate().rev() {
        let mut item = make_item(&loot.data.tables, id, code, mode::CONTAINER, PAGE_INVENTORY, 0);
        item.pos = (x as i32, 0);
        loot.inventory(client).items.push(item);
    }
    world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: gate }).encode());
    let inventory = world.area.st.loot.as_mut().unwrap().inventory(client);
    assert!(!inventory.items.iter().any(|item| ids.contains(&item.guid)));
    // A checkpoint can run before the next frame. The first traveler waits for the build.
    assert_eq!(world.travel_pending(client), client == 0);
    check_save(world, peer, if client == 0 { ACT_III } else { ACT_IV }, true);
    if client == 1 {
        assert_eq!(world.game.clients[client].connection_state, STATE_CHANGING_ACT);
    }
    for _ in 0..100 {
        world.wait_for_act_builds();
        step(world);
        if world.client_act(client) == ACT_IV && world.game.clients[client].connection_state == STATE_IN_GAME {
            break;
        }
    }
    assert_eq!(world.client_act(client), ACT_IV);
    assert_eq!(world.game.clients[client].connection_state, STATE_IN_GAME);

    let sent = messages(world, peer);
    assert!(sent.windows(5).any(|packets| matches!(packets,
        [ItemOwned(eye), ItemOwned(heart), ItemOwned(brain), QuestInfo(info), Cinematic(_)]
            if [eye.item_id, heart.item_id, brain.item_id] == ids
                && [eye, heart, brain].iter().all(|item| item.action == 5 && item.owner_id == owner)
                && info.unit_type == 6
    )), "client {client} must see relic removals before the act change");
    let loading = |m: &ServerMessage| matches!(m, Cinematic(_) | UnloadComplete(_) | LoadAct(_) | LoadComplete(_));
    let sequence: Vec<_> = sent.iter().filter(|m| loading(m)).collect();
    assert!(matches!(
        sequence.as_slice(),
        [Cinematic(s2c::Cinematic { cinematic: 4 }), UnloadComplete(_), LoadAct(load), LoadComplete(_)]
            if load.act == ACT_IV && i32::from(load.town_area) == PANDEMONIUM_FORTRESS
                && load.game_seed == world.rng.map_seed() && load.object_seed == world.rng.object_seed()
    ), "client {client} received {sequence:?}");
    let fortress = |m: &ServerMessage| matches!(m, RoomAdd(r) if i32::from(r.area) == PANDEMONIUM_FORTRESS);
    assert!(sent.iter().any(fortress));
    let other = messages(world, peers[1 - client]);
    assert!(!other.iter().any(|m| matches!(m, ItemOwned(item) if ids.contains(&item.item_id))));
    assert!(!other.iter().any(|m| loading(m) || fortress(m)), "only the traveler should load the Fortress");
}

struct OpenGate {
    world: LiveWorld,
    peers: [Peer; 2],
    bridge: u32,
    gate: u32,
    room: usize,
    landing: Position,
}

fn opened_gate() -> OpenGate {
    let (mut world, peers) = durance();
    let q = world.area.quests().unwrap();
    let guardian = &q.quest(int::GUARDIAN).sp.a3q6;
    assert!(guardian.bridge_valid && guardian.bridge2_valid);
    let (bridge, gate) = (guardian.bridge2_guid, guardian.bridge_guid);
    let act = &world.act_slot(ACT_III).world;
    let deck = act.object(bridge).unwrap();
    let portal = act.object(gate).unwrap();
    assert_eq!((deck.class, deck.mode), (341, 0));
    assert_eq!((portal.class, portal.shape.operate, portal.mode), (342, operate::PORTAL_TO_ACT4, 0));
    let room = act.global_room(deck.room);
    let [x, y] = deck.position;
    let [gx, gy] = portal.position;
    let west = x - deck.shape.size[0] / 2 - 2;
    let blocked = |world: &LiveWorld, x, y| {
        world.area.map().block_player_type(Some(room), x, y, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
    };
    assert!(blocked(&world, x, y));
    assert!(!blocked(&world, west, y));
    for (client, at) in [west, west - 3].into_iter().enumerate() {
        world.with_frame_state(|state, area, game| relocate(state, area, game, client, room, [at, y])).unwrap().unwrap();
    }
    // Let both clients enter the level and the area pick up their rooms before the kill.
    step(&mut world);
    step(&mut world);
    for client in 0..2 {
        assert!(walk_pos(&world, client).0 < x as u32, "both players start west of the bridge");
    }
    let boss = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 242).expect("generated Mephisto");
    let mephisto = UnitRef { unit_type: unit::MONSTER, guid: boss.guid };
    assert_eq!(world.room_level(boss.room.unwrap() as usize), Some(DURANCE));
    assert!(world.area.quests().unwrap().attached[&mephisto].contains(&int::GUARDIAN));
    assert!(world.area.kill_scripted(mephisto.guid, 0));
    assert_eq!(world.area.quests().unwrap().quest(int::GUARDIAN).sp.a3q6.player_count, 2);
    step(&mut world);
    let mode = |world: &LiveWorld, guid| world.act_slot(ACT_III).world.object(guid).unwrap().mode;
    assert_eq!(mode(&world, gate), 1);
    check_travel(&mut world, peers, [false, false]);

    // The bridge first starts moving, then removes its collision on the next poll.
    for _ in 0..24 {
        step(&mut world);
        if mode(&world, bridge) == 1 {
            break;
        }
    }
    assert_eq!(mode(&world, bridge), 1);
    assert!(blocked(&world, x, y));
    for _ in 0..24 {
        step(&mut world);
    }
    assert_eq!((mode(&world, bridge), mode(&world, gate)), (2, 2));
    assert!(!blocked(&world, x, y));
    assert!(blocked(&world, gx + 2, gy - 7), "the northern moat remains impassable");

    let landing = Position { x: (gx - 2) as u16, y: y as u16 };
    OpenGate { world, peers, bridge, gate, room, landing }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn guardian_gate_opens_in_the_first_room_update_after_the_kill() {
    use d2_gs::skill_casts::CastPacket;

    let (mut world, peers) = durance();
    let guardian = &world.area.quests().unwrap().quest(int::GUARDIAN).sp.a3q6;
    let gate = guardian.bridge_guid;
    let act = &world.act_slot(ACT_III).world;
    let deck = act.object(guardian.bridge2_guid).unwrap();
    let room = act.global_room(deck.room);
    let [x, y] = deck.position;
    let west = [x - deck.shape.size[0] / 2 - 2, y];
    let delay = (act.object(gate).unwrap().shape.frame_cnt[1] >> 8).max(1);
    // Keep the second player in town, outside the gate's room updates.
    world.with_frame_state(|state, area, game| relocate(state, area, game, 0, room, west)).unwrap().unwrap();
    step(&mut world);
    step(&mut world);
    for peer in peers {
        world.flush(peer, false);
    }

    let boss = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 242).unwrap().guid;
    assert!(world.area.kill_scripted(boss, 0));
    let gate_modes = |world: &mut LiveWorld, peer| {
        messages(world, peer).into_iter().filter_map(|message| match message {
            ServerMessage::Cast(CastPacket::ObjectState { unit_id, anim_mode, .. }) if unit_id == gate => Some(anim_mode),
            _ => None,
        }).collect::<Vec<_>>()
    };
    step(&mut world);
    assert_eq!(gate_modes(&mut world, peers[0]), [1]);
    assert!(gate_modes(&mut world, peers[1]).is_empty());
    let act = &world.act_slot(ACT_III).world;
    assert!(act.object_events.iter().any(|e| e.guid == gate && e.kind == 1 && e.at == world.game.frame + delay));
    step(&mut world);
    assert!(gate_modes(&mut world, peers[0]).is_empty());
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn two_players_cross_the_western_durance_bridge_and_enter_act_four_separately() {
    let OpenGate { mut world, peers, bridge, gate, landing, .. } = opened_gate();
    cross_and_enter(&mut world, peers, 0, gate, landing);
    check_travel(&mut world, peers, [true, false]);
    let arrival = walk_pos(&world, 0);
    let act = &world.act_slot(ACT_III).world;
    assert_eq!((act.object(bridge).unwrap().mode, act.object(gate).unwrap().mode), (2, 2));
    cross_and_enter(&mut world, peers, 1, gate, landing);
    check_travel(&mut world, peers, [true, true]);
    assert_eq!([walk_pos(&world, 0), walk_pos(&world, 1)], [arrival; 2]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn open_gate_refuses_a_late_joiner_but_repeats_travel_without_a_second_cinematic() {
    let OpenGate { mut world, gate, room, landing, .. } = opened_gate();
    world.ensure_act(ACT_IV).unwrap();
    for (id, completed) in [(3u16, false), (4, true)] {
        let peer = Peer { identity: PeerIdentity(id), connection: ConnectionId(u64::from(id)) };
        let mut joiner = player(u32::from(id), if completed { b"Veteran" } else { b"Late" }, 0);
        joiner.act = ACT_III;
        if completed {
            for quest in [real::GUARDIAN, real::KHALIM, real::ABLE_ACT4] {
                joiner.quest_record[usize::from(quest)] = 1 << qs::COMPLETED;
            }
        }
        world.admit(peer, joiner.client.clone(), &joiner, &[], None, &|_, _, _| Ok(())).unwrap();
        let client = world.index(peer).unwrap();
        for _ in 0..100 {
            step(&mut world);
            if world.game.clients[client].connection_state == STATE_IN_GAME {
                break;
            }
        }
        assert_eq!(world.game.clients[client].connection_state, STATE_IN_GAME);
        let point = [i32::from(landing.x), i32::from(landing.y)];
        world.with_frame_state(|s, a, g| {
            relocate(s, a, g, client, room, point)?;
            room_change(s, a, g, client)
        }).unwrap().unwrap();
        assert_eq!(walk_pos(&world, client), (u32::from(landing.x), u32::from(landing.y)));
        assert_eq!(world.act_slot(ACT_III).world.object(gate).unwrap().mode, 2);
        assert!(!world.is_trade_busy(client));
        assert!(!check_waypoint(&world.waypoints[client], FORTRESS_WAYPOINT));
        let q = world.area.quests_mut().unwrap();
        let p = q.player_by_client(client).unwrap();
        assert_eq!(q.qget(p, real::GUARDIAN, qs::COMPLETED), completed);
        assert!(!q.qget(p, real::GUARDIAN, qs::JUST_COMPLETED));
        assert_eq!(q.qget(p, real::ABLE_ACT4, qs::COMPLETED), completed);
        // Even an earlier trip for this client must remain queued in its original order.
        let first = q.requests.len();
        q.request(Request::EnableWaypoint { client, level: PANDEMONIUM_FORTRESS });
        q.request(Request::SetMode { unit: UnitRef { unit_type: unit::OBJECT, guid: gate }, mode: 0 });
        q.request(Request::InitLevel { client, level: PANDEMONIUM_FORTRESS });
        let pending = q.requests.clone();
        world.flush(peer, false);
        world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: gate }).encode());
        assert_eq!(world.area.quests().unwrap().requests, pending);
        world.area.quests_mut().unwrap().requests.truncate(first);
        assert!(!world.area.st.pending_interacts.contains_key(&client));
        let sent = messages(&mut world, peer);
        assert!(!sent.iter().any(|m| matches!(m, ServerMessage::Cinematic(_))));
        assert_eq!(sent.iter().any(|m| matches!(m, ServerMessage::LoadAct(load) if load.act == ACT_IV)), completed);
        assert!(!world.travel_pending(client));
        world.remove(peer);
        check_save(&mut world, peer, if completed { ACT_IV } else { ACT_III }, completed);
    }
}
