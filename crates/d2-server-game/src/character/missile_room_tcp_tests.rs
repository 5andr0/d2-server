//! An admitted pair uses raw loopback sockets for Throw, movement and queued output.
//! Only the starting positions and equipped stack are staged. The live frame loop runs
//! the animation, impact, child timers, path traversal and room callbacks.

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    time::Duration,
};

use d2_gs::{
    d2gs::Position,
    d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c},
    movement::MoveCommand,
    skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget},
};

use super::{LiveWorld, Peer, admit_pair, area_pos, moving, player, quest_timer_tests::populate, step};
use super::super::{itemtail_tests::{carried, decode_messages}, relocate};
use crate::{
    egress::flush::GameType,
    item::{equip::body, generate::{PAGE_NONE, flag, mode, stat}},
    monster::live::combat::{MissileEvent, Retire, item_bridge, skill},
    path::{COLLIDE_MISSILE_BARRIER, COLLIDE_MONSTER, PLAYER_MOVE_MASK},
    transport::{Compression, Connection},
    world::generated::{COMMITTED_MAP_SEED, MOOR_LEVEL},
};

const THROWER: u32 = 0x1234;
const POTION: usize = 47;
const CLOUD: usize = 222;
// The potion adds three repetitions of the cloud's nine-frame loop.
const LIFETIME: u32 = 60 + 3 * (19 - 10);

struct Wire {
    peer: Peer,
    client: TcpStream,
    server: Connection<TcpStream>,
    seen: Vec<ServerMessage>,
}

impl Wire {
    fn new(peer: Peer) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let stream = listener.accept().unwrap().0;
        for socket in [&client, &stream] {
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            socket.set_nodelay(true).unwrap();
        }
        let server = Connection::greet(stream, Compression::Raw).unwrap();
        let mut greeting = [0; 2];
        client.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, [0xaf, 0]);
        Self { peer, client, server, seen: Vec::new() }
    }

    fn send(&mut self, world: &mut LiveWorld, command: ClientMessage) {
        self.client.write_all(&command.encode()).unwrap();
        assert_eq!(self.server.receive().unwrap(), Some(command));
        world.apply(self.peer, self.server.received_frame());
    }

    // One open-host flush per frame. Use the actual raw write lengths, so a short TCP
    // read or a reveal spilling into a later dispatch cannot masquerade as silence.
    fn flush(&mut self, world: &mut LiveWorld) {
        let mut bytes = Vec::new();
        world.flush_with_game_type(self.peer, GameType::OpenHost, false, &mut |node| {
            self.server.send_encoded_group(node.to_vec()).unwrap();
            let start = bytes.len();
            bytes.resize(start + node.len(), 0);
            self.client.read_exact(&mut bytes[start..]).unwrap();
            node.len()
        });
        for message in decode_messages([bytes]) {
            assert!(!matches!(&message, ServerMessage::RemoveUnit(u) if u.unit_type == 3),
                "missile removal for {:?} at {}: {message:?}", self.peer, world.game.frame);
            self.seen.push(message);
        }
    }

    fn missiles(&self) -> impl Iterator<Item = &s2c::Missile> {
        self.seen.iter().filter_map(|m| match m {
            ServerMessage::Missile(packet) => Some(packet),
            _ => None,
        })
    }
}

fn tick(world: &mut LiveWorld, wires: &mut [Wire; 2]) {
    step(world);
    for wire in wires {
        wire.flush(world);
    }
}

fn drain(world: &mut LiveWorld, wires: &mut [Wire; 2]) {
    for _ in 0..40 {
        if world.game.clients.iter().all(|c| !c.queue.has_dispatch_head()) {
            return;
        }
        tick(world, wires);
    }
    panic!("room output did not drain");
}

/// Find an open eastbound crossing and a third room gained at that edge. Keep
/// the impact and the full cloud spread on open ground inside the third room.
fn positions(world: &LiveWorld) -> ([i32; 2], [i32; 2]) {
    let act = &world.act_slot(0).world;
    let map = world.area.map();
    let open = |x, y| map.cell_at(x, y).is_some_and(|mask| {
        mask & (PLAYER_MOVE_MASK | COLLIDE_MONSTER | COLLIDE_MISSILE_BARRIER) == 0
    });
    let quiet = |x: i32, y: i32| world.area.st.units.iter().all(|u| {
        u.pos.0.abs_diff(x).max(u.pos.1.abs_diff(y)) > 12
    });
    for (east, room) in act.rooms.iter().enumerate().filter(|(_, r)| r.level == MOOR_LEVEL) {
        let x = room.origin[0] * 5 - 1;
        for y in room.origin[1] * 5 + 2..(room.origin[1] + room.size[1]) * 5 - 2 {
            let Some(west) = act.room_at([x, y]) else { continue };
            if act.rooms[west].level != MOOR_LEVEL || !quiet(x, y)
                || !(-2..=5).all(|dx| (-2..=2).all(|dy| open(x + dx, y + dy)))
            {
                continue;
            }
            for &gain in act.near(east) {
                let r = act.rooms[gain];
                if r.level != MOOR_LEVEL || act.near(west).contains(&gain) {
                    continue;
                }
                for cy in r.origin[1] * 5 + 6..(r.origin[1] + r.size[1]) * 5 - 6 {
                    for cx in r.origin[0] * 5 + 6..(r.origin[0] + r.size[0]) * 5 - 6 {
                        if quiet(cx, cy) && (-5..=5).all(|dx| (-5..=5).all(|dy| open(cx + dx, cy + dy))) {
                            return ([cx - 3, cy], [x, y]);
                        }
                    }
                }
            }
        }
    }
    panic!("no clear Blood Moor crossing with a new neighbor");
}

fn setup() -> (LiveWorld, [Wire; 2], u32) {
    let mut owner = player(THROWER, b"Thrower", 0);
    owner.client.level = 24;
    let mut observer = player(2, b"Watcher", 0);
    let unit = observer.client.unit.as_mut().unwrap();
    unit.max_stamina = 100 << 8;
    unit.stamina = unit.max_stamina;
    let (mut world, peers) = admit_pair(owner, observer, COMMITTED_MAP_SEED);
    populate(&mut world, 0, MOOR_LEVEL);
    let st = &mut world.area.st;
    let loot = st.loot.as_mut().unwrap();
    let mut stack = carried(loot, *b"gpl ", mode::EQUIPMENT, PAGE_NONE, (0, 0));
    stack.body_loc = body::RIGHT_ARM;
    stack.flags |= flag::IDENTIFIED;
    stack.set(stat::QUANTITY, 5);
    loot.inventory(0).primary_weapon = Some(stack.guid);
    loot.inventory(0).items.push(stack);
    let owner = st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    item_bridge::sync_arms(st, owner);

    let (thrower, watcher) = positions(&world);
    for (index, point) in [thrower, watcher].into_iter().enumerate() {
        let act = &world.act_slot(0).world;
        let room = act.global_room(act.room_at(point).unwrap());
        world.with_frame_state(|s, a, g| relocate(s, a, g, index, room, point)).unwrap().unwrap();
        assert_eq!(area_pos(&world, index), (point[0], point[1]));
    }
    let mut wires = peers.map(Wire::new);
    tick(&mut world, &mut wires);
    drain(&mut world, &mut wires);
    for wire in &mut wires {
        wire.seen.clear();
    }
    (world, wires, owner)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn gas_clouds_are_assigned_only_on_room_gain_over_tcp() {
    let (mut world, mut wires, owner) = setup();
    let (x, y) = area_pos(&world, 0);
    let (wx, wy) = area_pos(&world, 1);
    let (cx, cy) = (x + 3, y);
    let room = world.game.clients[0].room.unwrap();
    let act = &world.act_slot(0).world;
    let r = act.rooms[act.local_room(room as usize).unwrap()];
    let [rx, ry] = r.origin.map(|c| c as u16);
    let visible = |world: &LiveWorld| world.game.clients[1].adjacent_rooms.contains(&room);
    assert!(r.contains_subtile([cx, cy]));
    assert!(!visible(&world));

    wires[0].send(&mut world, ClientMessage::SelectSkill(c2s::SelectSkill {
        skill: skill::THROW as u16, hand: 0x8000, source: u32::MAX,
    }));
    wires[0].send(&mut world, ClientMessage::Cast(CastCommand {
        hand: CastHand::Left, repeat: CastRepeat::Press, stand: false,
        target: CastTarget::Point { x: cx as u16, y: cy as u16 },
    }));
    for _ in 0..40 {
        tick(&mut world, &mut wires);
        if world.area.st.combat.events.iter().any(|e| matches!(e,
            MissileEvent::Launch { missile: CLOUD, owner: id, .. } if *id == owner))
        {
            break;
        }
    }
    let birth = world.game.frame;
    let events = &world.area.st.combat.events;
    let (bottle, release) = events.iter().find_map(|e| match e {
        MissileEvent::Launch { missile: POTION, owner: id, guid, frame, quantity: 4, .. }
            if *id == owner => Some((*guid, *frame)),
        _ => None,
    }).expect("normal Throw spent one potion");
    // At three quarters of a subtile per pass, the bottle reaches the aim on pass four.
    assert_eq!(birth, release + 4);
    assert!(events.contains(&MissileEvent::Retire {
        frame: birth, guid: bottle, cell: (cx, cy), why: Retire::Expired,
    }));
    let children: Vec<_> = events.iter().filter_map(|e| match e {
        MissileEvent::Launch { frame, guid, owner: id, missile: CLOUD, .. }
            if *frame == birth && *id == owner => Some(*guid),
        _ => None,
    }).collect();
    assert_eq!(children.len(), 8);
    tick(&mut world, &mut wires);
    drain(&mut world, &mut wires);
    assert!(world.game.clients[0].adjacent_rooms.contains(&room));
    assert!(!visible(&world));
    assert!(wires.iter().all(|wire| wire.missiles().next().is_none()));

    let run = |x| ClientMessage::Move(MoveCommand::Run(Position { x, y: wy as u16 }));
    wires[1].send(&mut world, run((wx + 3) as u16));
    while !visible(&world) {
        assert!(world.game.frame - birth < 10, "observer did not cross the edge");
        tick(&mut world, &mut wires);
    }
    // Count missile passes at the room change, even if the corresponding queue
    // node is written several frames later. The slow clouds are still in their
    // birth cell. Their destinations distinguish the newest-first room links.
    let age = world.game.frame - birth;
    assert!((1..=10).contains(&age));
    drain(&mut world, &mut wires);
    let expected = [
        (-2, 2), (-2, 0), (-2, -2), (0, -2), (2, -2), (2, 0), (2, 2), (0, 2),
    ].map(|(dx, dy)| s2c::Missile {
        zero_01: 0, missile: CLOUD as u16, x: cx, y: cy, first_x: cx + dx, first_y: cy + dy,
        current_frame: (LIFETIME - age) as i16, unit_type: 0, unit_id: THROWER as i32, level: 1, pierce: 0,
    });
    let gain = ServerMessage::RoomAdd(s2c::RoomAdd { x: rx, y: ry, area: MOOR_LEVEL as u8 });
    let seen = &wires[1].seen;
    let first = seen.iter().position(|m| matches!(m, ServerMessage::Missile(_))).expect("cloud reveal");
    assert_eq!(seen[..first].iter().rev().find(|m| matches!(m, ServerMessage::RoomAdd(_))), Some(&gain));
    assert_eq!(wires[1].missiles().cloned().collect::<Vec<_>>(), expected);
    assert!(wires[0].missiles().next().is_none());
    wires[1].seen.clear();
    tick(&mut world, &mut wires);
    assert!(visible(&world));
    while moving(&world, 1).is_some() {
        assert!(world.game.frame - birth < 24, "observer did not finish the run");
        tick(&mut world, &mut wires);
    }
    assert!(wires[1].missiles().next().is_none());

    wires[1].send(&mut world, run((wx - 1) as u16));
    for _ in 0..24 {
        tick(&mut world, &mut wires);
        if !visible(&world) {
            break;
        }
    }
    assert!(!visible(&world));
    assert!(world.game.frame < birth + LIFETIME);
    while world.game.frame <= birth + LIFETIME {
        tick(&mut world, &mut wires);
    }
    drain(&mut world, &mut wires);
    assert!(world.game.clients[0].adjacent_rooms.contains(&room));
    assert!(wires[1].seen.contains(&ServerMessage::RoomRemove(s2c::RoomRemove {
        x: rx, y: ry, area: MOOR_LEVEL as u8,
    })));
    assert!(wires.iter().all(|wire| wire.missiles().next().is_none()));
    for child in children {
        assert!(world.area.st.combat.events.iter().any(|e| matches!(e,
            MissileEvent::Retire { frame, guid, why: Retire::Expired, .. }
                if *guid == child && *frame == birth + LIFETIME)), "expiry of cloud {child}");
    }
}
