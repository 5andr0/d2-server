//! Movement and monster population on routes from the Rogue Encampment.
//!
//! A run with no path points leaves the player idle. Player path type 7 falls back to A* only
//! within 18 cells (squared distance at most 0x144). Longer legs keep the straight route. Movement
//! mask 0x1C09 excludes both monster footprints (0x100) and corpses (0x8000).

use std::collections::BTreeMap;

use d2_gs::{d2gs::Position, d2gs_messages::{ClientMessage, ServerMessage, c2s}, movement::MoveCommand};

use crate::{
    egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
    multi_peer::{ConnectionId, Peer, PeerIdentity},
};

use super::{pmode, LivePlayer, LiveWorld};

include!("../../../../tests/support/live_world_route.rs");
include!("../../../../tests/support/series_town_route.rs");

fn player() -> LivePlayer {
    let client = Client {
        guid: 1,
        unit: Some(PlayerVitals {
            hitpoints: 4000 << 8,
            max_life: 4000 << 8,
            stamina: 1000 << 8,
            max_stamina: 1000 << 8,
            ..PlayerVitals::default()
        }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    LivePlayer {
        native_items: None,
        client,
        strength: 30,
        dexterity: 20,
        vitality: 25,
        energy: 10,
        armor_class: 5,
        stat_points: 0,
        new_skills: 0,
        gold_bank: 0,
        saved_stats: Vec::new(),
        spoken: 0,
        intro2: 0,
        items: None,
        gold: 0,
        expansion: true,
        difficulty: 0,
        ladder: false,
        quest_record: [0; 48],
        hireling: None,
        act: 0,
        skills: Vec::new(),
        golem: None,
        hands: None,
        hotkeys: None,
        hireling_items: Vec::new(),
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    }
}

fn run([x, y]: [u16; 2]) -> Vec<u8> {
    MoveCommand::Run(Position { x, y }).encode()
}

struct Probe {
    world: LiveWorld,
    peer: Peer,
    frame: u32,
}

impl Probe {
    fn at(&self) -> [u16; 2] {
        self.world.slots[0].as_ref().unwrap().walker.path.subtile()
    }

    fn advance(&mut self) {
        self.world.frame(self.frame, BTreeMap::new()).unwrap();
        self.frame += 1;
    }

    fn step(&mut self) {
        self.advance();
        self.world.flush(self.peer, false);
    }

    fn step_messages(&mut self) -> Vec<ServerMessage> {
        self.advance();
        super::itemtail_tests::messages(&mut self.world, self.peer)
    }

    fn interact(&mut self, unit_id: u32, answered: impl Fn(&ServerMessage) -> bool) {
        let request = ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id });
        self.world.apply(self.peer, &request.encode());
        for _ in 0..60 {
            if self.step_messages().iter().any(&answered) {
                return;
            }
        }
        panic!("no expected reply from object {unit_id} at {:?}", self.at());
    }

    /// Runs toward `target` in legs of at most 40 cells (the realm seat's `approach`); returns
    /// where the player stopped.
    fn run_to(&mut self, target: [u16; 2], frames: u32) -> [u16; 2] {
        self.approach(target, 1, frames)
    }

    fn approach(&mut self, target: [u16; 2], reach: u16, frames: u32) -> [u16; 2] {
        let mut idle = 0;
        let mut last = self.at();
        for i in 0..frames {
            let at = self.at();
            if distance(at, target) <= reach {
                break;
            }
            if i % 6 == 0 {
                let leg = [0, 1].map(|axis| {
                    let d = (i32::from(target[axis]) - i32::from(at[axis])).clamp(-40, 40);
                    (i32::from(at[axis]) + d) as u16
                });
                self.world.apply(self.peer, &run(leg));
            }
            self.step();
            if self.at() == last {
                idle += 1;
                if idle > 60 {
                    break;
                }
            } else {
                idle = 0;
                last = self.at();
            }
        }
        self.at()
    }
}

fn attack(guid: u32) -> Vec<u8> {
    let mut packet = vec![0x06];
    packet.extend_from_slice(&1u32.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

fn offset(at: [u16; 2], dx: i32, dy: i32) -> [u16; 2] {
    [(i32::from(at[0]) + dx) as u16, (i32::from(at[1]) + dy) as u16]
}

fn distance(a: [u16; 2], b: [u16; 2]) -> u16 {
    a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1]))
}

impl Probe {
    fn in_town(player: &LivePlayer) -> Self {
        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), player, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
        let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        world.admit(peer, player.client.clone(), player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        Probe { world, peer, frame: 1 }
    }

    fn start(player: &LivePlayer) -> Self {
        let mut p = Self::in_town(player);
        for target in &LIVE_ROUTE[..=LIVE_ROUTE_MOOR_FROM] {
            p.run_to(*target, 300);
        }
        p
    }

    fn mode(&mut self) -> u32 {
        self.world.area.player_mode_mut(0).map_or(u32::MAX, |m| *m)
    }

    fn moving(&self) -> Option<u32> {
        self.world.slots[0].as_ref().unwrap().walker.moving
    }

    fn dump(&mut self, at: [u16; 2]) {
        self.world.area.map_mut().active_act = Some(0);
        for y in i32::from(at[1]) - 4..=i32::from(at[1]) + 4 {
            let row: Vec<String> = (i32::from(at[0]) - 6..=i32::from(at[0]) + 6)
                .map(|x| self.world.area.map().cell_at(x, y).map_or("----".into(), |c| format!("{c:04x}")))
                .collect();
            eprintln!("{y}: {}", row.join(" "));
        }
    }
}

/// Visit the stash and cross town so both passes of town population precede waypoint travel.
/// Check assignments in client order, including the waypoint revealed before its neighbors.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn jail_level_one_waypoint_from_town_before_first_walk() {
    use crate::seed::streams::UnitType;

    let mut hero = player();
    hero.client.class = 1;
    hero.client.level = 1;
    hero.client.unit = Some(PlayerVitals {
        hitpoints: 400 << 8, max_life: 400 << 8,
        mana: 15 << 8, max_mana: 15 << 8,
        stamina: 90 << 8, max_stamina: 90 << 8,
        ..PlayerVitals::default()
    });
    hero.strength = 60;
    hero.energy = 15;
    hero.dexterity = 25;
    hero.skills = vec![(40, 3), (48, 7)];
    hero.waypoints[1] = 0x41; // Rogue Encampment and Jail Level 1.
    let mut p = Probe::in_town(&hero);
    assert_eq!(p.world.rng.map_seed(), 3);
    assert_eq!(p.at(), LIVE_TOWN_START);
    let town: Vec<_> = (0..10).flat_map(|_| p.step_messages()).collect();
    let object = |class| town.iter().find_map(|m| match m {
        ServerMessage::WorldObject(o) if o.object == class => Some((o.unit_id, [o.x, o.y])),
        _ => None,
    });
    let (stash, stash_at) = object(267).expect("town stash");
    let (waypoint, waypoint_at) = object(119).expect("town waypoint");
    assert_eq!((stash, stash_at), (17, [4466, 4629]));
    assert_eq!((waypoint, waypoint_at), (10, [4499, 4609]));

    let at = p.approach(stash_at, 2, 300);
    assert!(distance(at, stash_at) <= 2, "stalled at {at:?} on the way to the stash");
    p.interact(stash, |m| matches!(m, ServerMessage::TradeAction(a) if a.action == 0x10));
    for _ in 0..6 {
        p.step();
    }
    let close = ClientMessage::UiButton(c2s::UiButton { button: 0x12, param_high: 0, param_low: 0 });
    p.world.apply(p.peer, &close.encode());
    for _ in 0..6 {
        p.step();
    }
    for &target in std::iter::once(&LIVE_TOWN_START).chain(SERIES_START_TO_WAYPOINT) {
        let at = p.approach(target, 3, 300);
        assert!(distance(at, target) <= 3, "stalled at {at:?} on the way to {target:?}");
    }
    // The final run target is short of the waypoint. Interacting completes the approach.
    p.interact(waypoint, |m| {
        matches!(m, ServerMessage::WaypointMenu(menu) if menu.unit_id == waypoint && menu.data == hero.waypoints)
    });
    assert_eq!(p.world.shared_guids.last(UnitType::Monster), 12);
    assert_eq!(p.world.shared_guids.last(UnitType::Object), 22);

    let travel = ClientMessage::Waypoint(c2s::Waypoint { waypoint_id: waypoint, area: 0x1d });
    p.world.apply(p.peer, &travel.encode());
    let arrival: Vec<_> = (0..12).flat_map(|_| p.step_messages()).collect();
    // The destination is revealed directly and then again with the neighboring rooms.
    let rooms: Vec<_> = arrival.iter().filter_map(|m| match m {
        ServerMessage::RoomAdd(r) => Some((r.area, [r.x * 5, r.y * 5])),
        _ => None,
    }).collect();
    assert_eq!(rooms, [(29, [17740, 5360]), (29, [17740, 5300]), (29, [17800, 5300]), (29, [17740, 5360])]);
    let placement = arrival.iter().find_map(|m| match m {
        ServerMessage::Reassign(r) if r.unit_type == 0 && r.unit_id == hero.client.guid => Some([r.x, r.y]),
        _ => None,
    });
    assert_eq!(placement, Some([17763, 5398]));
    let assignments: Vec<_> = arrival.iter().filter_map(|message| match message {
        ServerMessage::WorldObject(o) => Some((UnitType::Object, o.unit_id, o.object, [o.x, o.y])),
        ServerMessage::AssignNpc(n) => Some((UnitType::Monster, n.unit_id, n.class_id, [n.x, n.y])),
        _ => None,
    }).collect();
    assert_eq!(assignments, [
        (UnitType::Object, 23, 157, [17764, 5399]),
        (UnitType::Monster, 20, 22, [17775, 5311]),
        (UnitType::Monster, 19, 22, [17769, 5310]),
        (UnitType::Monster, 18, 22, [17775, 5307]),
        (UnitType::Monster, 17, 22, [17771, 5311]),
        (UnitType::Monster, 16, 22, [17772, 5308]),
        (UnitType::Monster, 15, 384, [17771, 5322]),
        (UnitType::Monster, 14, 384, [17767, 5327]),
        (UnitType::Monster, 13, 384, [17768, 5324]),
        (UnitType::Object, 27, 13, [17780, 5335]),
        (UnitType::Object, 26, 263, [17809, 5338]),
        (UnitType::Object, 25, 29, [17839, 5331]),
        (UnitType::Object, 24, 14, [17830, 5325]),
    ]);
}

const FALLEN: i32 = 19;
const COLD_PLAINS: i32 = 3;

/// A walk changes the game stream before the first Cold Plains Fallen creates its level's
/// appearance sets. Compare each live unit with the set selected during room population on
/// that route, including the first unit that rolled the sets.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cold_plains_fallen_use_their_own_appearances_with_or_without_a_blood_moor_walk() {
    use crate::preset_resources::act1_town::moor_border::room_population::{Components, MONSTER};
    use crate::world::generated::MOOR_LEVEL;

    let fallen_field = |world: &LiveWorld, level: i32| {
        world.area.st.level_regions[&level].fields.iter().find(|f| i32::from(f.class_id) == FALLEN).copied()
    };
    for walk in [false, true] {
        let mut p = if walk {
            let mut p = Probe::start(&player());
            p.run_to([4645, 4628], 300);
            p
        } else {
            Probe::in_town(&player())
        };
        p.step();
        let act = &p.world.act_slot(0).world;
        let has_fallen = |level| {
            act.population.units.iter().any(|u| u.kind == MONSTER && u.class == FALLEN && act.rooms[u.room].level == level)
        };
        assert_eq!(has_fallen(MOOR_LEVEL), walk);
        assert!(!has_fallen(COLD_PLAINS));
        let moor = fallen_field(&p.world, MOOR_LEVEL).expect("Blood Moor roster includes Fallen");
        assert_eq!(moor.variants.map(|set| [set[5], set[7], set[8]]), [[1, 0, 0], [2, 1, 0], [0, 0, 0]]);
        assert_eq!(fallen_field(&p.world, COLD_PLAINS), None);

        p.world.host_init_level(0, COLD_PLAINS, 0).unwrap();
        // Activate the rooms around the destination, then populate them on the next pass.
        p.step();
        p.step();
        let act = &p.world.act_slot(0).world;
        let region = &act.population.wild.iter().find(|level| level.id == COLD_PLAINS).unwrap().region;
        let field = region.fields.iter().find(|f| f.class == FALLEN).expect("Cold Plains Fallen");
        let live = &p.world.area.st;
        let registered = fallen_field(&p.world, COLD_PLAINS).expect("registered on the first spawn");
        assert_eq!(registered.count, 3);
        assert_eq!(registered.variants, field.components.map(|set| set.map(|v| v as u8)));
        assert_eq!(fallen_field(&p.world, MOOR_LEVEL), Some(moor));
        let mut checked = 0;
        for unit in &act.population.units {
            if unit.kind != MONSTER || unit.class != FALLEN || act.rooms[unit.room].level != COLD_PLAINS {
                continue;
            }
            let Components::Pack(index) = unit.monster.as_ref().unwrap().components else {
                panic!("Fallen should select a regional appearance");
            };
            let monster = live.units.iter().find(|u| u.kind == MONSTER as u32 && u.guid == unit.guid as u32).expect("live Fallen");
            assert_eq!(monster.components, registered.variants[index as usize], "walk={walk}, Fallen {}", unit.guid);
            checked += 1;
        }
        assert!(checked > 1, "walk={walk}: expected both registration and reuse");
    }
}

/// Send the waypoint selection to the admitted player's live world. Advance once to activate
/// the destination rooms and once to populate them, then read the complete reveal through EOF.
fn cold_plains_trip_over_tcp(p: &mut Probe, waypoint_id: u32) -> Vec<ServerMessage> {
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    };
    use crate::transport::{Compression, Connection};

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let mut server = Connection::greet(listener.accept().unwrap().0, Compression::Raw).unwrap();
    let travel = ClientMessage::Waypoint(c2s::Waypoint { waypoint_id, area: COLD_PLAINS as u32 });
    client.write_all(&travel.encode()).unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        client.read_to_end(&mut bytes).unwrap();
        bytes
    });
    assert_eq!(server.receive().unwrap(), Some(travel));
    p.world.apply(p.peer, server.received_frame());
    for _ in 0..2 {
        p.advance();
        p.world.flush_with(p.peer, true, &mut |node| {
            server.send_encoded_group(node.to_vec()).unwrap();
            node.len()
        });
    }
    drop(server);
    super::itemtail_tests::decode_messages([reader.join().unwrap()])
}

/// The waypoint reveal must carry the selected pack for every visible Fallen. The walk
/// changes the random stream, so look up each selection in that trip's Cold Plains roster.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cold_plains_waypoint_reveals_regional_fallen_over_tcp_with_or_without_a_blood_moor_walk() {
    use crate::preset_resources::act1_town::moor_border::room_population::{Components, MONSTER};
    use crate::world::generated::{MOOR_LEVEL, TOWN_LEVEL};
    use d2_gs::monsters::{self, AssignStop, MonsterClassId};

    struct Widths<'a>(&'a crate::monster::live::Rules);
    impl monsters::AssignTables for Widths<'_> {
        fn comp_info(&self, _: MonsterClassId, component: usize) -> Option<u32> {
            self.0.class.components.counts.get(component).copied().map(u32::from)
        }
        fn stat_send_bits(&self, stat: u16) -> Option<(u8, u8)> {
            self.0.states.stats.get(usize::from(stat)).map(|s| (s.param_bits, s.bits))
        }
    }

    let mut hero = player();
    hero.waypoints[1] = 3; // Rogue Encampment and Cold Plains.
    for walk in [false, true] {
        let mut p = Probe::in_town(&hero);
        assert_eq!(p.world.rng.map_seed(), 3);
        if walk {
            let route = &LIVE_ROUTE[..LIVE_ROUTE_MOOR_FROM + 3];
            for &target in route {
                p.run_to(target, 300);
            }
            p.step();
            let act = &p.world.act_slot(0).world;
            let room = act.local_room(p.world.game.clients[0].room.unwrap() as usize).unwrap();
            assert_eq!(act.rooms[room].level, MOOR_LEVEL);
            for &target in route.iter().rev() {
                p.run_to(target, 300);
            }
        }
        for &target in SERIES_START_TO_WAYPOINT {
            let at = p.approach(target, 3, 300);
            assert!(distance(at, target) <= 3, "walk={walk}, stalled at {at:?} approaching {target:?}");
        }
        let act = &p.world.act_slot(0).world;
        let waypoint = act.objects.iter()
            .find(|o| o.class == 119 && act.rooms[o.room].level == TOWN_LEVEL)
            .expect("town waypoint").guid;
        p.interact(waypoint, |m| {
            matches!(m, ServerMessage::WaypointMenu(menu) if menu.unit_id == waypoint && menu.data == hero.waypoints)
        });
        let arrival = cold_plains_trip_over_tcp(&mut p, waypoint);
        assert!(arrival.iter().any(|m| matches!(m, ServerMessage::RoomAdd(r) if i32::from(r.area) == COLD_PLAINS)));

        let act = &p.world.act_slot(0).world;
        let region = &act.population.wild.iter().find(|level| level.id == COLD_PLAINS).unwrap().region;
        let field = region.fields.iter().find(|f| f.class == FALLEN).expect("Cold Plains Fallen");
        let visible = &p.world.game.clients[0].adjacent_rooms;
        let mut expected = BTreeMap::new();
        for unit in &act.population.units {
            if unit.kind != MONSTER || unit.class != FALLEN || act.rooms[unit.room].level != COLD_PLAINS
                || !visible.contains(&(act.global_room(unit.room) as u32))
            {
                continue;
            }
            let Components::Pack(index) = unit.monster.as_ref().unwrap().components else {
                panic!("expected a regional appearance for Fallen {}", unit.guid);
            };
            let pieces = field.components[index as usize].map(|v| v as u8);
            expected.insert(unit.guid as u32, (pieces != [0; 16]).then_some(pieces));
        }
        assert!(expected.len() > 1, "walk={walk}, expected a group of visible Fallen");
        let live = &p.world.area.st;
        for message in arrival {
            let ServerMessage::AssignNpc(npc) = message else { continue };
            if i32::from(npc.class_id) != FALLEN {
                continue;
            }
            let guid = npc.unit_id;
            let want = expected.remove(&guid).unwrap_or_else(|| panic!("walk={walk}, unexpected Fallen {guid}"));
            let unit = live.units.iter().find(|u| u.kind == MONSTER as u32 && u.guid == guid).unwrap();
            let widths = Widths(live.rules_for(unit));
            let bits = monsters::decode_assign_bits(MonsterClassId(npc.class_id), &npc.bits, Some(&widths));
            assert_eq!(bits.stop, AssignStop::Complete, "walk={walk}, Fallen {guid}");
            assert_eq!(bits.components, want, "walk={walk}, Fallen {guid}");
        }
        assert!(expected.is_empty(), "walk={walk}, missing Fallen {expected:?}");
    }
}

/// A 40-cell leg from the block west of shrine 31 finds no steps. A shorter leg within the A*
/// radius routes around the obstruction.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_run_leg_beyond_the_a_star_radius_idles_beside_the_moor_block() {
    let mut p = Probe::start(&player());
    let shrine = p.run_to([4667, 4622], 600);
    assert!(distance(shrine, [4667, 4622]) <= 4, "the run reaches shrine 31's east side: {shrine:?}");
    let goal = LIVE_ROUTE[LIVE_ROUTE_MOOR_FROM - 1];
    let stop = p.run_to(goal, 400);
    eprintln!("run back toward {goal:?} stops at {stop:?}");
    p.dump(stop);
    assert!(distance(stop, goal) > 18, "the straight legs stop short of route point 16: {stop:?}");

    // A 40-cell leg toward the goal: no path points, Neutral, no step.
    let leg = [0, 1].map(|axis| (i32::from(stop[axis]) + (i32::from(goal[axis]) - i32::from(stop[axis])).clamp(-40, 40)) as u16);
    let d = [0, 1].map(|axis| i32::from(leg[axis]) - i32::from(stop[axis]));
    assert!(d[0] * d[0] + d[1] * d[1] > 0x144, "the leg lies beyond the A* radius");
    p.world.apply(p.peer, &run(leg));
    assert_eq!((p.moving(), p.mode()), (None, pmode::NEUTRAL), "PlayerModeSetIdleMode for a path without points");
    for _ in 0..10 {
        p.step();
    }
    assert_eq!(p.at(), stop, "an idle player does not step");

    // A leg within 18 cells (14 west, 8 south: 260 <= 0x144) walks around the block.
    let short = offset(stop, -14, 8);
    p.world.apply(p.peer, &run(short));
    assert_eq!(p.moving(), Some(pmode::RUN), "A* finds a path around the block");
    for _ in 0..30 {
        p.step();
    }
    let after = p.at();
    eprintln!("short leg {short:?} -> {after:?}");
    assert!(distance(after, stop) >= 5, "the short leg moves the player: {after:?}");
    let back = p.run_to(goal, 400);
    assert!(distance(back, goal) <= 1, "from the open side the legs reach route point 16: {back:?}");
}

/// Keep attacking a dead Fallen for 100 frames, then run back along the route. Neither the repeated
/// attack nor corpse collision should prevent movement.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_dead_fallen_beside_the_moor_block_does_not_hold_the_player() {
    let mut p = Probe::start(&player());
    let spot = p.run_to([4645, 4628], 300);
    eprintln!("fight spot {spot:?}");
    // Rooms bordering town remain unpopulated. Move the nearest living Fallen (MonStats 19) three
    // cells east of the fight so it is in AI range.
    let spot_at = (i32::from(spot[0]), i32::from(spot[1]));
    let fallen = (0..p.world.area.st.units.len())
        .filter(|&i| {
            let u = &p.world.area.st.units[i];
            u.kind == 1 && u.class_id == 19 && !u.dead()
        })
        .min_by_key(|&i| {
            let pos = p.world.area.st.units[i].pos;
            (pos.0 - spot_at.0).abs().max((pos.1 - spot_at.1).abs())
        })
        .expect("a Fallen in the route rooms");
    let guid = p.world.area.st.units[fallen].guid;
    eprintln!("Fallen {guid} at {:?}, relocated beside the fight spot", p.world.area.st.units[fallen].pos);
    p.world.area.with_ctx(|ctx| ctx.relocate_monster(fallen as u32, spot_at.0 + 3, spot_at.1));
    // Set up a one-hit kill so the remaining attacks target a corpse.
    p.world.area.st.units[fallen].set(crate::monster::live::stat::HITPOINTS, 1 << 8);
    let mut dead_at = None;
    let mut corpse_orders = 0;
    let mut modes = Vec::new();
    for f in 0..900u32 {
        // A new order can restart a swing before its hit frame. Let each live attempt
        // finish, then issue attacks every four frames for a full 100 frames after death.
        let attack_now = match dead_at {
            None => f == 0 || p.mode() == pmode::NEUTRAL,
            Some(d) => f <= d + 100 && (f - d) % 4 == 0,
        };
        if attack_now {
            if dead_at.is_some() {
                corpse_orders += 1;
            }
            p.world.apply(p.peer, &attack(guid));
        }
        p.step();
        let (fm, pm) = (p.world.area.st.units[fallen].mode, p.mode());
        if modes.last() != Some(&(pm, fm)) {
            modes.push((pm, fm));
        }
        if matches!(fm, 0 | 12) && dead_at.is_none() {
            dead_at = Some(f);
        }
        if dead_at.is_some_and(|d| f > d + 160) {
            break;
        }
    }
    eprintln!("(player mode, fallen mode) changes: {modes:?}");
    assert!(dead_at.is_some(), "Fallen {guid} dies");
    assert_eq!(corpse_orders, 25);
    let corpse = p.world.area.st.units[fallen].pos;
    let at = p.at();
    eprintln!("player {at:?} beside the corpse at {corpse:?}");
    p.dump(at);
    assert_eq!(p.mode(), pmode::NEUTRAL, "the attacks on the corpse end in Neutral");
    let goal = LIVE_ROUTE[LIVE_ROUTE_MOOR_FROM - 1];
    let back = p.run_to(goal, 400);
    assert!(distance(back, goal) <= 1, "the legs back along the route reach route point 16: {back:?}");
}
