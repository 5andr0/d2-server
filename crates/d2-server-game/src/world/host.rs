//! TCP host for walking through generated rooms. Each iteration reads commands, advances one frame
//! and flushes client packets on a 40 ms interval. Populate rooms before movement, run timers and
//! unit output, update client rooms and readiness, then process unit update flags. State 3 advances
//! to 4 once every nearby room is active.
//!
//! Idle players can start a run with 0x03. Path changes and arrival queue room updates. Nearby
//! observers receive movement (0x0F, byte 0x17) with the post-movement position or a stop (0x0D,
//! byte 7) with life percentage. The walker receives neither. A hit, block or death interrupts the
//! run without an arrival message.
//!
//! Quest registration precedes game data during character load. Level changes notify quests before
//! NPC introductions and room packets. Quest timers run every twentieth frame after update flags
//! and before idle cleanup. Fixtures can supply a stationary NPC and designate Blood Moor rooms as
//! level 8 for Den of Evil events and counters. Each frame represents 40 ms.

#![cfg_attr(not(test), allow(dead_code))]

use std::cell::RefCell;
use std::io::{self, Read};
use std::net::{TcpListener, TcpStream};

use crate::egress::{
    Halt,
    control::{self, HostedClient, HostedGame, ShutdownStep},
    direct::{self, ClientSocket, Mode, TcpClient},
    flush::{self, DispatchGate, FlushOutcome, GameType},
    frame::{self, Client, Game, ModeMessage, STATE_CHANGING_ACT, STATE_IN_GAME, STATE_JOINING},
    vitals, writers,
};
use d2_gs::{d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s_frame_len, s2c}, skill_casts::CastPacket};

use super::{
    free_coords,
    generated::{World, WorldSource},
    object_ops,
    portal::{self, PortalOperate},
    transition::{self, PlayerUnit, RoomChange},
};
use crate::act_environment::ActEnvironment;

use crate::{
    monster::live::{Area, Event, PlayerSpec, SpawnSpec, combat::pmode, quest_hooks::NpcCommand},
    preset_resources::act1_town::moor_border::{room_population::PopulationStart, room_tiles::MoorTileStage},
    path::{DynamicPath, PathEnv},
    quest::{
        ModeFilter, Quests, Region, Request, Seeds, Spawn, Target, UnitRef,
        act1::LEVEL_DEN,
        act_of_level, qs, real,
        hooks, int,
        session::{JoiningPlayer, player_join_game},
    },
    seed::Seed,
};

/// Movement bytes for Neutral, Walk and Run.
const MOVE_BYTE_NEUTRAL: u8 = 7;
const MOVE_BYTE_WALK: u8 = 0x01;
const MOVE_BYTE_RUN: u8 = 0x17;
/// Player footprint width.
const PLAYER_SIZE: i32 = 2;
const PLAYER_UNIT_TYPE: u8 = 0;
/// Unmodified Classic walk and run speeds from charstats, in Q8.
pub(crate) const WALK_VELOCITY: i32 = 6 << 8;
pub(crate) const RUN_VELOCITY: i32 = 9 << 8;

/// One player of the world host.
#[derive(Clone)]
pub(crate) struct WorldClient {
    /// The client with its unit (the unit position is replaced by `start`).
    pub(crate) client: Client,
    pub(crate) player: PlayerSpec,
    /// The JoinAct placement subtile.
    pub(crate) start: [i32; 2],
    /// How many 0x03 commands the scripted client sends; each is read when the player is idle.
    pub(crate) walks: usize,
    /// The difficulty's saved intro bank (`PlayerIntro`), for the town entry flags.
    pub(crate) saved_intro: u8,
    /// The portal commands the scripted client sends after its walks, in order.
    pub(crate) portal: Vec<PortalStep>,
}

/// A scripted portal command. `Walk` and `Operate` are read once an object reached the client
/// after its last `Scroll` or `Operate` (the client reacts to the object packets it received).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PortalStep {
    /// Use a town portal scroll (0x20). The item host handles the scroll and its 0x7C packet.
    Scroll,
    /// 0x03 toward an object the client saw.
    Walk,
    /// Interact with an object (0x13).
    Operate,
    /// Travel by waypoint (0x49) after allowing a frame for the client to answer the list.
    Waypoint,
    /// 0x03 read once the player is idle, without waiting for an object.
    Run,
    /// Choose an NPC menu entry (0x38) once the client receives the NPC's initialization packet,
    /// two frames after reveal.
    Menu { class: i32 },
}

/// Room set and population start for a host that replaces the current act on travel.
pub(crate) struct NextAct<'a> {
    pub(crate) source: &'a WorldSource,
    pub(crate) stage: MoorTileStage,
    /// The game's population start (its region seed; the game-wide seeds and GUIDs continue
    /// from the current act, [`World::next_act`]).
    pub(crate) start: PopulationStart,
    /// Initial seed sent in 0x03. The low word selects the map for all acts and the high word seeds
    /// objects.
    pub(crate) init_seed: (u32, u32),
}

/// One cross-act transfer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ActChange {
    pub(crate) frame: u32,
    pub(crate) client: usize,
    pub(crate) level: i32,
    /// The spawn room and subtile in the new act's room set.
    pub(crate) room: usize,
    pub(crate) at: [i32; 2],
    /// Rooms hidden when leaving the old act.
    pub(crate) hidden: Vec<usize>,
    /// The index in [`WorldReport::changes`] of the reveal in the new act; the changes from it
    /// on index the new act's rooms (and [`WorldReport::rooms`]).
    pub(crate) first_change: usize,
}

/// One portal command the host read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PortalRecord {
    pub(crate) frame: u32,
    pub(crate) client: usize,
    pub(crate) step: PortalStep,
    /// The operated object, or the field and town portals of a scroll.
    pub(crate) objects: Vec<u32>,
    pub(crate) outcome: String,
}

#[derive(Clone)]
pub(crate) struct WorldHost {
    pub(crate) clients: Vec<WorldClient>,
    pub(crate) frames: u32,
    /// The quest control and its fixtures; `None` runs without quests.
    pub(crate) quests: Option<QuestHost>,
}

/// A fixture NPC standing where the town's preset population would hold it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QuestNpc {
    pub(crate) class: i32,
    pub(crate) guid: u32,
    pub(crate) at: [i32; 2],
    pub(crate) seed: (u32, u32),
}

/// A scripted client command the host reads in the incoming phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuestCommand {
    /// 0x13 with a monster.
    Interact(u32),
    /// 0x30.
    Cancel(u32),
    /// 0x31 (`npc guid`, string id).
    Gossip(u32, u16),
}

impl QuestCommand {
    fn opcode(self) -> u8 {
        match self {
            Self::Interact(_) => 0x13,
            Self::Cancel(_) => 0x30,
            Self::Gossip(..) => 0x31,
        }
    }
}

/// The quest part of the world host.
#[derive(Clone, Debug)]
pub(crate) struct QuestHost {
    /// Game seed draw used to initialize quest state.
    pub(crate) seed_draw: u32,
    pub(crate) expansion: bool,
    pub(crate) npc: Option<QuestNpc>,
    /// World rooms that stand in for the Den of Evil (level 8).
    pub(crate) den_rooms: Vec<usize>,
    /// Per client, `(frame, command)`: read once the game frame reached `frame`, before the
    /// client's walks.
    pub(crate) commands: Vec<Vec<(u32, QuestCommand)>>,
    /// The client whose player kills the stand-in Den's monsters (one per frame, once its
    /// player stands in the first stand-in room).
    pub(crate) killer: Option<usize>,
}

/// What the quest hooks did.
#[derive(Clone, Debug, Default)]
pub(crate) struct QuestReport {
    /// `(frame, client, command, outcome)`.
    pub(crate) commands: Vec<(u32, usize, QuestCommand, Option<NpcCommand>)>,
    /// Frame, client and old and new levels for each quest area change.
    pub(crate) entered: Vec<(u32, usize, i32, i32)>,
    /// `(frame, guid)` of each scripted kill.
    pub(crate) kills: Vec<(u32, u32)>,
    /// The monsters the stand-in Den attached A1Q1 to.
    pub(crate) attached: Vec<u32>,
    /// Frames when quest timers ran.
    pub(crate) timer_frames: Vec<u32>,
    pub(crate) den_region: Region,
    pub(crate) requests: Vec<Request>,
    pub(crate) unported: Vec<String>,
    /// The final quest records by client.
    pub(crate) records: Vec<[u16; 48]>,
    /// The NPC fixture's 0x2C/0x8A are on the wire; its spawn frame.
    pub(crate) npc_spawned: bool,
}

/// The level the quest code reads for a world room (the stand-in Den rooms read level 8).
fn quest_level(world: &World<'_>, den_rooms: &[usize], room: usize) -> i32 {
    if den_rooms.contains(&room) { LEVEL_DEN } else { world.rooms[room].level }
}

/// What the host did, for assertions next to the wire.
#[derive(Clone, Debug, Default)]
pub(crate) struct WorldReport {
    pub(crate) frames: u32,
    pub(crate) flushes: Vec<(usize, FlushOutcome)>,
    /// Every room change, the JoinAct placements first.
    pub(crate) changes: Vec<RoomChange>,
    /// Per frame, each client's unit position after the movement.
    pub(crate) positions: Vec<Vec<[i32; 2]>>,
    /// Per frame, every monster `(guid, room, position)`.
    pub(crate) monsters: Vec<Vec<(u32, Option<u32>, (i32, i32))>>,
    /// The frame at which each client reached connection state 4.
    pub(crate) in_game: Vec<Option<u32>>,
    /// `(frame, client, target, path found)` of each 0x03.
    pub(crate) walks: Vec<(u32, usize, [u16; 2], bool)>,
    /// Frame, GUID and room for each monster created during population.
    pub(crate) spawned: Vec<(u32, u32, u32)>,
    /// Rooms in allocation order.
    pub(crate) allocation: Vec<usize>,
    /// The logical near lists of every room.
    pub(crate) near: Vec<Vec<usize>>,
    /// `(level, tile origin)` of every room.
    pub(crate) rooms: Vec<(i32, [i32; 2], [i32; 2])>,
    pub(crate) populated: Vec<bool>,
    /// Unported cross-level tile-link merges (`World::seam_links`).
    pub(crate) seam_links: Vec<(usize, usize, [i32; 2])>,
    /// Town owner, Blood Moor room and tile for each cross-level tile update.
    pub(crate) seam_merges: Vec<(usize, usize, [i32; 2])>,
    pub(crate) events: Vec<Event>,
    /// `(frame, client)` of each walk a combat mode interrupted.
    pub(crate) interrupted: Vec<(u32, usize)>,
    /// Per client, its player's portal flags at the end.
    pub(crate) portal_flags: Vec<u32>,
    /// Frame and room for each idle room freed.
    pub(crate) freed: Vec<(u32, usize)>,
    /// `(frame, guid, saved)` of each monster the cleanup saved or freed.
    pub(crate) unit_disposals: Vec<(u32, u32, bool)>,
    /// Frame, GUID and room for each restored monster.
    pub(crate) restored: Vec<(u32, u32, u32)>,
    pub(crate) quest: QuestReport,
    /// The live AI's room table at the end: `(room, town, room list, seed)`.
    pub(crate) ai_rooms: Vec<(u32, bool, Vec<u32>, (u32, u32))>,
    /// The act room list at the end with each room's seed (world side).
    pub(crate) act_seeds: Vec<(usize, (u32, u32))>,
    pub(crate) portal: Vec<PortalRecord>,
    /// Frame, client, origin and destination for each visible relocation.
    pub(crate) relocations: Vec<(u32, usize, [i32; 2], [i32; 2])>,
    /// Frame, client and GUID for each queued removal sent as 0x0A.
    pub(crate) drlg_sends: Vec<(u32, usize, u32)>,
    /// The objects alive at the end.
    pub(crate) objects: Vec<u32>,
    /// `World::object_disposals` and `World::object_restores`.
    pub(crate) object_disposals: Vec<(u32, u32, i32, [i32; 2], bool)>,
    pub(crate) object_restores: Vec<(u32, usize, i32, [i32; 2])>,
    /// Act transitions in order. Final world fields describe the last act.
    pub(crate) act_changes: Vec<ActChange>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Copy of the egress host's `read_client_packet`.
fn read_client_packet(stream: &mut impl Read, input: &mut Vec<u8>) -> io::Result<Vec<u8>> {
    loop {
        match c2s_frame_len(input) {
            FrameLen::Complete(size) if input.len() >= size => return Ok(input.drain(..size).collect()),
            FrameLen::Unsupported => return Err(invalid(format!("unsupported opcode {:#04x}", input[0]))),
            FrameLen::Complete(_) | FrameLen::Incomplete => {}
        }
        let mut chunk = [0; 512];
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "client closed before its scripted command"));
        }
        input.extend_from_slice(&chunk[..read]);
    }
}

/// Copy of the egress host's `expect_command`.
fn expect_command(stream: &mut impl Read, input: &mut Vec<u8>, opcode: u8) -> io::Result<Vec<u8>> {
    let packet = read_client_packet(stream, input)?;
    if packet[0] != opcode {
        return Err(invalid(format!("expected {opcode:#04x}, got {:#04x}", packet[0])));
    }
    ClientMessage::decode(&packet).map_err(|error| invalid(error.to_string()))?;
    Ok(packet)
}

struct Connection {
    socket: TcpClient,
    reader: TcpStream,
    input: Vec<u8>,
}

/// Copy of the egress host's `flush_one` without `PlayerPos`.
fn flush_one(game: &mut Game, index: usize, socket: &mut TcpClient, report: &mut WorldReport) -> Result<(), Halt> {
    let frame_no = game.frame;
    let client = &mut game.clients[index];
    let state = client.connection_state;
    let Client { queue, room_ticker, basics, unit, .. } = client;
    let mut status = |queue: &mut _| {
        vitals::send_player_vital_stats(room_ticker, basics, unit.as_ref(), frame_no as i32, queue);
    };
    let mut send_halt = None;
    let mut send =
        |bytes: &[u8]| match direct::send_packet_to_client(Mode::InGame, Some(socket as &mut dyn ClientSocket), bytes, None) {
            Ok(sent) => sent,
            Err(error) => {
                send_halt = Some(error);
                0
            }
        };
    let outcome = flush::flush_client(queue, GameType::Closed, true, state, &mut status, &mut send);
    if let Some(error) = send_halt {
        return Err(error);
    }
    report.flushes.push((index, outcome));
    Ok(())
}

/// A player's movement: the dynamic path and whether it walks.
struct Walker {
    path: DynamicPath,
    moving: bool,
    life: u8,
    /// Whether path calculation requested an update this frame.
    do_update: bool,
    /// Room insertion order, retained across moves within the same room.
    room_link: u64,
    strength: i32,
    dexterity: i32,
    /// The move byte of the current move mode (Run or Walk).
    move_byte: u8,
}

impl Walker {
    /// Movement or stop packet sent to another client for the current mode.
    fn mode_to_others(&self, guid: u32) -> Vec<u8> {
        let [x, y] = self.path.subtile();
        if self.moving {
            let [target_x, target_y] = self.path.target;
            ServerMessage::PlayerMove(s2c::PlayerMove {
                unit_type: PLAYER_UNIT_TYPE,
                unit_id: guid,
                flags: self.move_byte,
                target_x,
                target_y,
                hit_class: 0,
                x,
                y,
            })
            .encode()
        } else {
            stop_packet(guid, [x, y], self.life)
        }
    }
}

/// The shared state of the frame callbacks.
struct Frame<'w, 'a> {
    world: &'w mut World<'a>,
    walkers: Vec<Walker>,
    intro: Vec<u8>,
    changes: Vec<RoomChange>,
    spawned: Vec<(u32, u32, u32)>,
    restored: Vec<(u32, u32, u32)>,
    interrupted: Vec<(u32, usize)>,
    error: Option<io::Error>,
    quest: Option<QuestFrame>,
    relocations: Vec<(u32, usize, [i32; 2], [i32; 2])>,
    drlg_sends: Vec<(u32, usize, u32)>,
    act_changes: Vec<ActChange>,
}

/// The quest state of the frame callbacks.
struct QuestFrame {
    den_rooms: Vec<usize>,
    counted: Vec<usize>,
    killer: Option<usize>,
    report: QuestReport,
}

impl Frame<'_, '_> {
    /// Every client's player unit as the room change reads it.
    fn players(&self, game: &Game) -> Vec<PlayerUnit> {
        players(&self.walkers, game)
    }
}

fn players(walkers: &[Walker], game: &Game) -> Vec<PlayerUnit> {
    walkers
        .iter()
        .enumerate()
        .map(|(index, walker)| PlayerUnit {
            room: walker.path.room,
            position: walker.path.subtile(),
            attributes: transition::init_attributes(&transition::loaded_base(game.clients[index].level, walker.strength, walker.dexterity), &[]),
            mode_to_others: Some(walker.mode_to_others(game.clients[index].guid)),
            mode_near_target: None,
            room_link: walker.room_link,
            state_list: None,
            items: Vec::new(),
        })
        .collect()
}

fn stop_packet(guid: u32, [x, y]: [u16; 2], life: u8) -> Vec<u8> {
    ServerMessage::Cast(CastPacket::PlayerHit {
        unit_type: PLAYER_UNIT_TYPE,
        unit_id: guid,
        hit_class: MOVE_BYTE_NEUTRAL,
        x,
        y,
        hit_type: 0,
        life,
    })
    .encode()
}


/// Populate rooms before the frame's missile timers.
fn prepare(state: &mut Frame<'_, '_>, area: &mut Area, game: &mut Game) -> io::Result<()> {
    state.world.frame = game.frame;
    // Update room membership for monsters that moved last frame.
    area.relocate_monsters(game);
    state.world.pull_room_seeds(area);
    let spawns = state.world.init_new_rooms_with_items(&mut area.st.map, area.st.loot.as_mut())?;
    state.world.push_rooms(area);
    hand_spawns(state, area, game, &spawns)?;
    for room in std::mem::take(&mut state.world.restored_item_rooms) {
        area.restore_room_items(room as u32, game);
    }
    link_population(state.world, area, game, &[], &[]);
    Ok(())
}

/// The new monsters of a population pass join the live area (the restored ones with their
/// saved state); the stand-in Den counts them.
fn hand_spawns(state: &mut Frame<'_, '_>, area: &mut Area, game: &mut Game, spawns: &[SpawnSpec]) -> io::Result<()> {
    let restored = std::mem::take(&mut state.world.restored);
    for spawn in spawns {
        if let Some(class) = spawn.class
            && let Some(rules) = state.world.rules_for_new_class(class)?
        {
            area.add_class(rules);
        }
        if restored.iter().any(|record| record.guid == spawn.guid) {
            // The restored units link at the head of the room list again.
            state.restored.push((game.frame, spawn.guid, spawn.room));
            continue;
        }
        state.spawned.push((game.frame, spawn.guid, spawn.room));
    }
    area.add_spawns_with_restores(game, spawns, game.clients.len(), &restored);
    area.apply_monster_traits(&std::mem::take(&mut state.world.spawn_traits));
    let clients = &state.world.clients;
    let occupied = |room: u32| clients.get(room as usize).is_some_and(|&count| count > 0);
    for record in &restored {
        area.restore_monster(record, &occupied);
    }
    let restored: Vec<u32> = restored.iter().map(|record| record.guid).collect();
    quest_spawns(state, area, game, spawns, &restored);
    Ok(())
}

fn movement_interrupted(area: &mut Area, index: usize) -> bool {
    area.player_mode_mut(index).is_some_and(|mode| {
        matches!(*mode, pmode::GETHIT | pmode::BLOCK | pmode::KNOCKBACK | pmode::DEATH | pmode::DEAD)
    })
}

/// Advance player movement for this frame.
fn advance_walkers(state: &mut Frame<'_, '_>, area: &mut Area, game: &mut Game) {
    for index in 0..state.walkers.len() {
        let walker = &mut state.walkers[index];
        if !walker.moving {
            continue;
        }
        if movement_interrupted(area, index) {
            walker.moving = false;
            walker.do_update = false;
            state.interrupted.push((game.frame, index));
            continue;
        }
        // Advance the path with movement budget 0x400.
        let room_before = walker.path.room;
        let moving = walker.path.advance_unit_along_path(
            &mut PathEnv { map: area.map_mut(), target: None, owner_collision_removable: true, can_be_in_town: true, seed: None },
            0x400,
        );
        walker.do_update |= walker.path.take_owner_update();
        area.mirror_player_path(index, &walker.path);
        let room_changed = walker.path.room != room_before;
        if room_changed {
            walker.room_link = crate::unit_guids::next_room_link();
            area.transfer_walker(game, index, walker.path.room);
        }
        let [x, y] = walker.path.subtile();
        if let Some(unit) = game.clients[index].unit.as_mut() {
            unit.position = (u32::from(x), u32::from(y));
        }
        if room_changed && state.walkers[index].path.room.is_some() {
            // Refresh visibility when movement changes rooms.
            let players = state.players(game);
            transition::update_player_path_visibility(game, None, &players, index, &mut state.walkers[index].path);
        }
        area.record_player_step(index, [x, y]);
        let walker = &mut state.walkers[index];
        let arrived = !moving;
        if arrived {
            // Arrival queues a neutral mode update.
            walker.moving = false;
            if let Some(mode) = area.player_mode_mut(index)
                && matches!(*mode, pmode::RUN | pmode::WALK)
            {
                *mode = pmode::NEUTRAL;
            }
        }
        let walker = &mut state.walkers[index];
        if arrived || walker.do_update {
            walker.do_update = false;
            let others = walker.mode_to_others(game.clients[index].guid);
            game.clients[index].mode_message = Some(ModeMessage { owner: None, others: Some(others) });
            frame::link_unit(game, index);
        }
    }
    // Teleport packet 0x15 uses the position at dispatch.
    for index in 0..state.walkers.len() {
        if game.clients[index].teleported.is_some() {
            let packet = portal::reassign(game.clients[index].guid, state.walkers[index].path.subtile());
            game.clients[index].teleported = Some(packet);
        }
    }
}

/// Count rooms and attach the Den quest to new monsters in the designated rooms. Once the killer
/// enters the first room, kill one monster per frame.
fn quest_spawns(
    state: &mut Frame<'_, '_>,
    area: &mut Area,
    game: &Game,
    spawns: &[SpawnSpec],
    restored: &[u32],
) {
    let Some(quest) = state.quest.as_mut() else { return };
    let Some(quests) = area.quests_mut() else { return };
    let rooms = quest.den_rooms.len() as i32;
    for &room in &quest.den_rooms {
        // Every initialised stand-in room counts, with or without monsters.
        if state.world.populated[room] && !quest.counted.contains(&room) {
            quest.counted.push(room);
            quests.count_room(LEVEL_DEN, rooms);
        }
    }
    for spawn in spawns {
        if !quest.den_rooms.contains(&(spawn.room as usize)) || restored.contains(&spawn.guid) {
            continue;
        }
        quests.count_spawn(LEVEL_DEN);
        if quests.attach(spawn.guid, int::DEN) {
            quest.report.attached.push(spawn.guid);
        }
    }
    let Some(killer) = quest.killer else { return };
    if state.walkers[killer].path.room != quest.den_rooms.first().copied() {
        return;
    }
    let alive: Vec<u32> = area.monster_guids().into_iter().filter(|&(_, _, dead)| !dead).map(|(guid, _, _)| guid).collect();
    let Some(&guid) = quest.report.attached.iter().find(|guid| alive.contains(guid)) else { return };
    if area.kill_scripted(guid, killer) {
        quest.report.kills.push((game.frame, guid));
    }
}

/// Keep quest location in sync with the player. Notify quests of level changes before sending room
/// packets.
fn quest_room_change(state: &mut Frame<'_, '_>, area: &mut Area, game: &mut Game, index: usize) {
    let Some(quest) = state.quest.as_mut() else { return };
    let Some(new) = state.walkers[index].path.room else { return };
    let old = game.clients[index].room.map(|room| room as usize);
    if old == Some(new) {
        return;
    }
    let old_level = old.map_or(0, |room| quest_level(state.world, &quest.den_rooms, room));
    let new_level = quest_level(state.world, &quest.den_rooms, new);
    let frame = game.frame;
    let units = world_units(&state.walkers, game);
    let world = &*state.world;
    let entered = area.with_quests_queued(game, |quests, seeds| {
        let Some(player) = quests.player_by_client(index) else { return false };
        quests.players[player].level = Some(new_level);
        quests.players[player].room = Some(new as u32);
        if old_level == new_level {
            return false;
        }
        let mut seeds = WorldSeeds { inner: seeds, world, players: &units };
        quests.on_player_entered_area(player, old_level, new_level, &mut seeds);
        // Town entry sends NPC introductions in 0x91.
        hooks::on_town_entered(quests, player, new_level);
        true
    });
    if entered == Some(true) {
        quest.report.entered.push((frame, index, old_level, new_level));
    }
}

/// Apply the room change and check readiness in state 3.
fn room_change(state: &mut Frame<'_, '_>, area: &mut Area, game: &mut Game, index: usize) -> io::Result<()> {
    quest_room_change(state, area, game, index);
    let players = state.players(game);
    state.world.pull_room_seeds(area);
    // With quests the town's 0x91 comes from the quest hook (`quest_room_change`).
    let intro = if state.quest.is_some() { 0 } else { state.intro[index] };
    let change = transition::update_client_room(state.world, area, game, &players, index, intro);
    // The rooms the change allocated or freed reach the AI's room table at once.
    state.world.push_rooms(area);
    if let Some(change) = change? {
        state.changes.push(change);
    }
    if let Some(room) = game.clients[index].room {
        game.clients[index].near_rooms_active = state.world.all_near_rooms_active(room as usize);
    }
    Ok(())
}

/// Every client's player unit as the world seeds read it: `(guid, room, position)`.
fn world_units(walkers: &[Walker], game: &Game) -> Vec<(u32, Option<usize>, [i32; 2])> {
    walkers.iter().enumerate().map(|(index, walker)| (game.clients[index].guid, walker.path.room, walker.path.subtile().map(i32::from))).collect()
}

/// The quest code's view of the act room set: the live area's seeds and units, plus the world's
/// objects (`portal_level`, `player_near`) and rooms (`room_at`).
struct WorldSeeds<'s, 'w, 'a> {
    inner: &'s mut dyn Seeds,
    world: &'w World<'a>,
    players: &'w [(u32, Option<usize>, [i32; 2])],
}

impl Seeds for WorldSeeds<'_, '_, '_> {
    fn player_seed(&mut self, client: usize) -> Option<&mut crate::seed::Seed> {
        self.inner.player_seed(client)
    }

    fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
        self.inner.spawn(spawn)
    }

    fn has_ai_sub(&mut self, unit: UnitRef) -> bool {
        self.inner.has_ai_sub(unit)
    }

    fn is_boss(&mut self, unit: UnitRef) -> bool {
        self.inner.is_boss(unit)
    }

    fn boss_drop_level(&mut self, unit: UnitRef) -> Option<i32> {
        self.inner.boss_drop_level(unit)
    }

    fn monsters_near(&mut self, rooms_of: UnitRef, class: i32, near: UnitRef, max_distance: i32, modes: ModeFilter) -> Vec<Target> {
        self.inner.monsters_near(rooms_of, class, near, max_distance, modes)
    }

    fn has_waypoint(&mut self, client: usize, level: i32) -> bool {
        self.inner.has_waypoint(client, level)
    }

    /// Level containing the player's own portal.
    fn portal_level(&mut self, client: usize) -> Option<i32> {
        self.world.player_portal_level(client)
    }

    fn player_alive(&mut self, client: usize) -> bool {
        self.inner.player_alive(client)
    }

    /// A player in the object's room strictly within the distance limit.
    fn player_near(&mut self, object: UnitRef, max_distance: i32) -> bool {
        if object.unit_type != portal::UNIT_OBJECT {
            return false;
        }
        let Some(object) = self.world.object(object.guid) else { return false };
        self.players.iter().any(|&(_, room, at)| {
            room == Some(object.room)
                && crate::path::unit_distance(at.map(|v| v as u16), portal::PLAYER_SIZE, object.position.map(|v| v as u16), object.shape.size[0]) < max_distance
        })
    }

    fn drop_sound(&mut self, code: u32) -> u16 {
        self.inner.drop_sound(code)
    }

    /// Search allocated Act I rooms by subtile.
    fn room_at(&mut self, act: u8, x: i32, y: i32) -> Option<u32> {
        if act != 0 {
            return None;
        }
        let room = self.world.room_at([x, y])?;
        self.world.activation.is_allocated(room).then_some(room as u32)
    }

    fn collides(&mut self, unit: UnitRef, x: i32, y: i32, mask: u32) -> bool {
        self.inner.collides(unit, x, y, mask)
    }
}

/// Set the destination and start walking or running from idle. Return false if no path exists.
fn start_move(walker: &mut Walker, area: &mut Area, game: &mut Game, index: usize, target: [u16; 2], walk: bool) -> bool {
    walker.path.set_sp1(target[0], target[1]);
    walker.path.restore_velocity_and_path_type();
    let found = walker.path.calculate_path(
        &mut PathEnv { map: area.map_mut(), target: None, owner_collision_removable: true, can_be_in_town: true, seed: None },
        false,
    );
    area.mirror_player_path(index, &walker.path);
    if found == 0 {
        return false;
    }
    walker.path.set_velocities(if walk { WALK_VELOCITY } else { RUN_VELOCITY });
    walker.moving = true;
    walker.move_byte = if walk { MOVE_BYTE_WALK } else { MOVE_BYTE_RUN };
    // Path and mode changes queue a room update.
    walker.do_update = true;
    if let Some(mode) = area.player_mode_mut(index) {
        *mode = if walk { pmode::WALK } else { pmode::RUN };
    }
    frame::link_unit(game, index);
    true
}

/// Run to the position requested in 0x03.
fn read_walk(state: &mut Frame<'_, '_>, area: &mut Area, game: &mut Game, connection: &mut Connection, index: usize, report: &mut WorldReport) -> io::Result<()> {
    let packet = expect_command(&mut connection.reader, &mut connection.input, 0x03)?;
    let target = [u16::from_le_bytes([packet[1], packet[2]]), u16::from_le_bytes([packet[3], packet[4]])];
    let found = start_move(&mut state.walkers[index], area, game, index, target, false);
    report.walks.push((game.frame, index, target, found));
    Ok(())
}

/// Queue initialization and updates for new objects.
pub(crate) fn link_objects(world: &World<'_>, game: &mut Game, guids: &[u32]) {
    for &guid in guids {
        if let Some(object) = world.object(guid) {
            let mut packets = object.init_packets(game);
            // Population objects without an update flag skip 0x0E.
            if !world.quiet_objects.contains(&guid) {
                packets.extend(object.update_packets());
            }
            frame::link_room_update(game, world.global_room(object.room) as u32, Some(guid), packets);
        }
    }
}

/// [`link_objects`] for `lead`, the objects and warps the population passes linked since the
/// last call in their creation order, then `tail`. Interleave monsters and restored items
/// with those links ([`Area::mark_population_units`]).
pub(crate) fn link_population(world: &mut World<'_>, area: &mut Area, game: &mut Game, lead: &[u32], tail: &[u32]) {
    use super::generated::PopulationLink;
    area.sync_player_portals(world);
    let players = frame::link_mark(game).0;
    let mut linked: Vec<PopulationLink> = lead.iter().map(|&guid| PopulationLink::Object(guid)).collect();
    linked.extend(world.take_population_links());
    linked.extend(tail.iter().map(|&guid| PopulationLink::Object(guid)));
    // Include gold piles created during object initialization.
    let marks = super::room_gold::link_objects_with_gold(world, area, game, &linked);
    area.mark_population_units(&world.population_monsters, &world.population_items, players, &marks[lead.len()..]);
    world.population_monsters.clear();
    world.population_items.clear();
    world.quiet_objects.clear();
}

/// Flush packets for objects linked to room update lists since the previous flush.
pub(crate) fn flush_object_updates(world: &mut World<'_>, game: &mut Game) {
    for (guid, room, packets) in world.take_object_updates() {
        frame::link_room_update(game, world.global_room(room) as u32, Some(guid), packets);
    }
}

/// Ormus opens the altar during his skill turn. Apply its animation before the
/// room update, leaving unrelated quest requests in their original order.
fn apply_gidbinn_altar(world: &mut World<'_>, area: &mut Area, frame: u32) {
    let Some(q) = area.quests_mut() else { return };
    if q.requests.is_empty() {
        return;
    }
    let Some(index) = q.find(int::BLADE) else { return };
    let Some(guid) = q.list[index].sp.a3q3.serpent_object_guid else { return };
    if world.object(guid).is_none() {
        return;
    }
    let altar = UnitRef { unit_type: crate::quest::unit::OBJECT, guid };
    q.requests.retain(|request| {
        match request {
            Request::SetMode { unit, mode } if *unit == altar => world.change_object_mode(guid, *mode),
            Request::SetEvent { unit, event, delay } if *unit == altar => world.set_object_event(guid, *event, frame.wrapping_add(*delay)),
            _ => return true,
        }
        false
    });
}

/// Dispatch object timers before processing the resulting links.
pub(crate) fn object_timers(world: &mut World<'_>, area: &mut Area, game: &mut Game) -> Result<(), Halt> {
    if world.town_level == super::generated::KURAST_DOCKTOWN {
        apply_gidbinn_altar(world, area, game.frame);
    }
    if world.town_level == super::generated::HARROGATH {
        // The last Ancient creates an object at the kill site. Link it before
        // this frame's room updates, leaving other quest requests in order.
        if let Some(quests) = area.quests_mut()
            && let Some(index) = quests.requests.iter().position(|request| matches!(
                request,
                Request::Spawn(Spawn::Object { class: crate::quest::a5q5::ANCIENTS_DEATH_OBJECT, room: Some(room), .. })
                    if world.local_room(*room as usize).is_some()
            ))
        {
            let request = quests.requests.remove(index);
            super::act45_live::apply_act45_quest_request(world, area, game, &request)
                .map_err(|_| Halt("failed to place the last Ancient's death object"))?;
        }
        for guid in area.st.broken_barricades.drain(..) {
            if let Some(object) = world.object_mut(guid) {
                // Combat already removed the vector at the instant of death.
                object.take_stamp();
                world.change_object_mode(guid, 2);
            }
        }
    }
    super::object_effects::resolve_countess_death(world, area, game);
    super::object_effects::apply_missile_object_hits(world, area, game.frame);
    // Trap spawns on event 4 share room seeds with live AI.
    world.pull_room_seeds(area);
    let base = world.room_base;
    let count = world.rooms.len();
    let act = crate::quest::act_of_level(world.town_level);
    super::object_effects::apply_boss_gate(world, area, act);
    area.map_mut().with_act_slice(base, count, act, |map| world.dispatch_object_events(map, game.frame))?;
    super::object_effects::hand_trap_spawns(world, area, game);
    super::object_effects::drain_object_requests(world, area, game)?;
    flush_object_updates(world, game);
    Ok(())
}

/// Use a town portal scroll for the selected client.
fn read_scroll(state: &mut Frame<'_, '_>, area: &mut Area, game: &mut Game, index: usize) -> io::Result<PortalRecord> {
    let walker = &state.walkers[index];
    let room = walker.path.room.ok_or_else(|| invalid("scroll without a room"))?;
    let at = walker.path.subtile().map(i32::from);
    let guid = game.clients[index].guid;
    state.world.pull_room_seeds(area);
    let cast = state.world.town_portal_scroll(area.map_mut(), index, guid, room, at)?;
    state.world.push_rooms(area);
    state.world.town_portal_quests(area, game, &cast)?;
    let mut record = PortalRecord { frame: game.frame, client: index, step: PortalStep::Scroll, objects: Vec::new(), outcome: String::new() };
    if cast.in_town {
        area.attach_player_event_sound(game, index, portal::SOUND_IN_TOWN, true);
        record.outcome = "in town".into();
        return Ok(record);
    }
    hand_spawns(state, area, game, &cast.spawns)?;
    // Link the field portal, any objects created while populating its destination, then the town
    // portal.
    if let Some((field, town)) = cast.portals {
        link_population(state.world, area, game, &[field], &[town]);
        record.objects = vec![field, town];
    } else {
        state.world.linked_objects.clear();
        state.world.linked_warps.clear();
        state.world.population_monsters.clear();
        state.world.population_items.clear();
        state.world.quiet_objects.clear();
    }
    area.attach_player_event_sound(game, index, portal::SOUND_CAST, false);
    let destroyed: Vec<_> = cast.destroyed.iter().map(|p| p.guid).collect();
    record.outcome = format!("destroyed {destroyed:?}, portals {:?}, {} spawns", cast.portals, cast.spawns.len());
    Ok(record)
}

/// Relocate the player to the destination room and subtile.
fn relocate(state: &mut Frame<'_, '_>, area: &mut Area, game: &mut Game, index: usize, room: usize, point: [i32; 2]) -> io::Result<()> {
    let map = area.map_mut();
    let mut target = point;
    let room = free_coords::with_neighbour_rooms(map, Some(room), &mut target, portal::PLAYER_SIZE, 0x1c09, false)
        .ok_or_else(|| invalid("ServerUnitRelocateUnit found no free coordinates (the portal operate halts)"))?;
    let walker = &mut state.walkers[index];
    let old = walker.path.room;
    let from = walker.path.subtile().map(i32::from);
    walker.moving = false;
    if !walker.path.move_unit_to_position(map, Some(room), target) {
        return Err(invalid("PathGetCollisionMaskAt refused the relocation (the portal operate halts)"));
    }
    let new = walker.path.room.unwrap_or(room);
    let [x, y] = walker.path.subtile();
    // Send the map reveal (0x07) directly to the player.
    let packet = transition::map_reveal(state.world, room);
    game.clients[index].queue_packet(&packet);
    frame::link_unit(game, index);
    let guid = game.clients[index].guid;
    let client = &mut game.clients[index];
    client.teleported = Some(portal::reassign(guid, [x, y]));
    client.unit_room = Some(new as u32);
    if let Some(unit) = client.unit.as_mut() {
        unit.position = (u32::from(x), u32::from(y));
    }
    if old != Some(new) {
        walker.room_link = crate::unit_guids::next_room_link();
    }
    state.relocations.push((game.frame + 1, index, from, [i32::from(x), i32::from(y)]));
    if old != Some(new) {
        let players = state.players(game);
        transition::update_player_path_visibility(game, None, &players, index, &mut state.walkers[index].path);
    }
    Ok(())
}

/// Notify quests when the player takes a portal from town.
fn quest_portal_entry(state: &mut Frame<'_, '_>, area: &mut Area, game: &mut Game, index: usize, old_level: i32, new_level: i32) {
    if state.quest.is_none() {
        return;
    }
    let units = world_units(&state.walkers, game);
    let world = &*state.world;
    let frame = game.frame;
    let entered = area.with_quests_queued(game, |quests, seeds| {
        let Some(player) = quests.player_by_client(index) else { return false };
        let mut seeds = WorldSeeds { inner: seeds, world, players: &units };
        quests.on_player_entered_area(player, old_level, new_level, &mut seeds);
        true
    });
    if entered == Some(true)
        && let Some(quest) = state.quest.as_mut()
    {
        quest.report.entered.push((frame, index, old_level, new_level));
    }
}

/// Waypoint travel is blocked for ten seconds after declaring hostility.
const WAYPOINT_HOSTILE_DELAY_MS: u32 = 10000;
/// Queue refusal sound 0x13 for the requesting player.
const SOUND_WAYPOINT_REFUSED: u16 = 0x13;

/// Waypoint travel (0x49) places the player in the destination level and resolves the act spawn. In
/// the spawn room, walk in place and send the player a stop packet (0x0D) with a three-subtile
/// offset.
fn take_waypoint<'a>(state: &mut Frame<'_, 'a>, area: &mut Area, game: &mut Game, index: usize, guid: u32, level: u16, acts: &mut Acts<'a>) -> io::Result<PortalRecord> {
    let mut record = PortalRecord { frame: game.frame, client: index, step: PortalStep::Waypoint, objects: vec![guid], outcome: String::new() };
    let level = i32::from(level);
    // This player has no hostility timestamp. The clock advances 40 ms per frame from zero.
    if WAYPOINT_HOSTILE_DELAY_MS > game.frame.wrapping_mul(40) {
        area.attach_player_event_sound(game, index, SOUND_WAYPOINT_REFUSED, true);
        state.world.clear_interact_info(index);
        record.outcome = "refused: hostile delay".into();
        return Ok(record);
    }
    let at = state.walkers[index].path.subtile().map(i32::from);
    if let Err(reason) = state.world.can_take_waypoint(index, guid, level, at, game.clients[index].class) {
        record.outcome = format!("refused: {reason}");
        return Ok(record);
    }
    let Some(travel) = state.world.take_waypoint(index, guid, level) else {
        record.outcome = "no travel".into();
        return Ok(record);
    };
    if act_of_level(travel.level) != act_of_level(state.world.town_level) {
        // Process NPC introductions before changing acts.
        let warp = warp_to_act(state, area, game, index, travel.level, travel.spawn_kind, acts)?;
        record.outcome = format!("{warp}; ");
    } else {
        state.world.pull_room_seeds(area);
        let spawned = state.world.init_level(area.map_mut(), travel.level, travel.spawn_kind, portal::PLAYER_SIZE)?;
        state.world.push_rooms(area);
        if let Some((room, point)) = spawned {
            relocate(state, area, game, index, room, point)?;
        }
    }
    let room = state.walkers[index].path.room;
    let mut moved = false;
    if let Some(room) = room {
        state.world.pull_room_seeds(area);
        let spawn_room = state.world.act_spawn_room(area.map_mut(), travel.level, travel.spawn_kind)?;
        state.world.push_rooms(area);
        if spawn_room == room {
            let [x, y] = state.walkers[index].path.subtile();
            start_move(&mut state.walkers[index], area, game, index, [x, y], true);
            let packet = ServerMessage::Cast(CastPacket::PlayerHit {
                unit_type: PLAYER_UNIT_TYPE,
                unit_id: game.clients[index].guid,
                hit_class: 1,
                x: x.wrapping_add(3),
                y: y.wrapping_add(3),
                hit_type: 0,
                life: 0,
            })
            .encode();
            game.clients[index].queue_packet(&packet);
            moved = true;
        }
    }
    let at = state.walkers[index].path.subtile().map(i32::from);
    if let Some(room) = room {
        state.world.alloc_waypoint_activation(at, room);
    }
    record.outcome += &format!("to level {} room {room:?} at {at:?}, spawn room move {moved}", travel.level);
    Ok(record)
}

/// Additional state needed to change acts.
struct Acts<'a> {
    next: Vec<NextAct<'a>>,
    players: Vec<PlayerSpec>,
}

/// Warriv's classes in Acts I and II and Meshif's in Acts II and III.
const WARRIV_ACT1: i32 = 0x9b;
const WARRIV_ACT2: i32 = 0xaf;
const MESHIF_ACT2: i32 = 0xd2;
const MESHIF_ACT3: i32 = 0x108;
/// Town destinations for Warriv and Meshif.
const ROGUE_ENCAMPMENT: i32 = 0x01;
const LUT_GHOLEIN: i32 = 0x28;
const KURAST_DOCKTOWN: i32 = 0x4b;
/// Maximum distance on either axis for NPC menu selection.
const MENU_RANGE: i32 = 0x32;

/// NPC menu selection (0x38) carries three 32-bit fields for menu state, NPC GUID and parameters.
/// Check that the NPC exists, is in range and has both AI and the interaction flag. Warriv (0x9b)
/// requires completion of Sisters to the Slaughter. Travel updates quests and enables the Lut
/// Gholein waypoint.
fn npc_menu<'a>(state: &mut Frame<'_, 'a>, area: &mut Area, game: &mut Game, index: usize, packet: &[u8], step: PortalStep, acts: &mut Acts<'a>) -> io::Result<PortalRecord> {
    let mut record = PortalRecord { frame: game.frame, client: index, step, objects: Vec::new(), outcome: String::new() };
    if packet.len() != 13 {
        record.outcome = "BAD_PARAMS: size".into();
        return Ok(record);
    }
    let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("four bytes"));
    let (menu_state, guid, _params) = (word(1), word(5), word(9));
    record.objects = vec![guid];
    let Some(npc) = area.menu_npc(guid) else {
        record.outcome = "BAD_TARGET: no such monster".into();
        return Ok(record);
    };
    // Check each axis against the interaction limit.
    let at = state.walkers[index].path.subtile().map(i32::from);
    if (at[0] - npc.pos.0).abs() > MENU_RANGE || (at[1] - npc.pos.1).abs() > MENU_RANGE {
        record.outcome = format!("out of range: player {at:?}, npc {:?}", npc.pos);
        return Ok(record);
    }
    if !npc.interact || !npc.has_ai {
        record.outcome = format!("UseMenu: class {} has no menu (interact flag or AI)", npc.class);
        return Ok(record);
    }
    if matches!(menu_state, 1..=3) {
        record.outcome = format!("UseMenu: menu state {menu_state} (trade, merc list) is not hosted by the test host");
        return Ok(record);
    }
    let travel = match npc.class {
        WARRIV_ACT1 => ("Warriv", false, Some((real::ANDARIEL, "SistersToTheSlaughter")), LUT_GHOLEIN, 0, true),
        WARRIV_ACT2 => ("Warriv2", false, None, ROGUE_ENCAMPMENT, 5, false),
        MESHIF_ACT2 => ("Meshif", true, Some((real::TOMBS, "TheSevenTombs")), KURAST_DOCKTOWN, 0, true),
        MESHIF_ACT3 => ("Meshif3", true, None, LUT_GHOLEIN, 5, false),
        _ => {
            record.outcome = format!("UseMenu: class {} has no travel branch in the test host", npc.class);
            return Ok(record);
        }
    };
    let (label, menu_zero, gate, dest_level, mode, enable_wp) = travel;
    if menu_zero && menu_state != 0 {
        record.outcome = format!("{label}: menu state {menu_state} ignored");
        return Ok(record);
    }
    if let Some((quest, quest_name)) = gate {
        let mut words: crate::quest::Record = [0; 48];
        for (slot, &value) in words.iter_mut().zip(&game.clients[index].quest_record) {
            *slot = value;
        }
        if !crate::quest::get(&words, quest, qs::COMPLETED) {
            record.outcome = format!("{label}: {quest_name} not completed");
            return Ok(record);
        }
    }
    let warp = warp_to_act(state, area, game, index, dest_level, mode, acts)?;
    // Enable the destination town waypoint for the current difficulty.
    if enable_wp && let Some(id) = state.world.waypoint_id(dest_level) {
        let mut waypoints = state.world.waypoints(index).copied().unwrap_or_else(object_ops::new_waypoints);
        object_ops::enable_waypoint(&mut waypoints, id);
        state.world.set_waypoints(index, waypoints);
    }
    record.outcome = format!("{label}: {warp}; QuestProcessActTransition needs the quest control (not hosted)");
    Ok(record)
}

/// Process NPC introductions before switching acts. This host supports one act at a time, so the
/// sole client must hide the old rooms before the new rooms and live area replace them.
fn warp_to_act<'a>(state: &mut Frame<'_, 'a>, area: &mut Area, game: &mut Game, index: usize, level: i32, spawn_type: i32, acts: &mut Acts<'a>) -> io::Result<String> {
    if game.clients.len() != 1 {
        return Err(invalid("ClientWarpToAct with other clients: the host runs one act at a time"));
    }
    if state.quest.is_some() {
        return Err(invalid("ClientWarpToAct with the quest control is not hosted"));
    }
    let act = act_of_level(level);
    let Some(pos) = acts.next.iter().position(|next| act_of_level(next.source.town_level) == act) else {
        return Err(invalid(format!("InitDrlgAct of act {act}: the host holds no room set for it")));
    };
    let next = acts.next.remove(pos);
    // Leaving town updates NPCs silently. Lut Gholein sends 0x91 only for previously introduced
    // NPCs, absent from these fixtures. This host skips the quest start and enters state 5.
    game.clients[index].connection_state = STATE_CHANGING_ACT;
    game.clients[index].near_rooms_active = false;
    // Generate the next act from the low seed word.
    let mut world = state.world.next_act(next.source, next.stage, next.start)?;
    world.add_players(game.clients.len());
    let mut map = world.map.take().expect("a new act holds its map");
    // Find the destination spawn for the player's footprint.
    let spawned = world.init_level(&mut map, level, spawn_type, PLAYER_SIZE)?;
    let Some((room, point)) = spawned else {
        return Err(invalid(format!("SpawnUnit found no room in level {level} (the client stays in state 5)")));
    };
    // Search for a free cell using mask 0x1c89 and increment 5.
    let mut at = point;
    let room = free_coords::with_increment(&map, Some(room), &mut at, PLAYER_SIZE, 0x1c89, 5)
        .ok_or_else(|| invalid("GetFreeCoordinatesWithIncrementValue found no room (the client stays in state 5)"))?;
    // The traveler has left the old room before its units are removed from view.
    state.walkers[index].path.room = None;
    let players = state.players(game);
    let hidden = transition::clear_client_room(state.world, Some(area), game, &players, index)?;
    // Send state 5, act entry (0x03) with the initial seed and town level, then the fresh
    // environment (0x53) before its first frame update.
    game.clients[index].queue_packet(&writers::state_command(5));
    let (low, high) = next.init_seed;
    let load = ServerMessage::LoadAct(s2c::LoadAct { act, game_seed: low, town_area: world.town_level as u16, object_seed: high });
    game.clients[index].queue_packet(&load.encode());
    let time = ActEnvironment::new().time_of_day();
    let timer = ServerMessage::ActTimer(s2c::ActTimer { index: time.cycle_index, ticks: time.ticks, eclipse: u8::from(time.eclipse) });
    game.clients[index].queue_packet(&timer.encode());
    // The new act takes the host's place; the old act's rooms and units go with it.
    std::mem::swap(state.world, &mut world);
    drop(world);
    let [x, y] = at.map(|v| v as u16);
    let walker = &mut state.walkers[index];
    if !walker.path.finish_relocation(&map, Some(room), at) {
        return Err(invalid("act spawn outside the destination rooms"));
    }
    state.world.map = Some(map);
    walker.moving = false;
    walker.room_link = crate::unit_guids::next_room_link();
    if let Some(unit) = game.clients[index].unit.as_mut() {
        unit.position = (u32::from(x), u32::from(y));
    }
    // Reveal the spawn neighborhood before building the new act's live area.
    let first_change = state.changes.len();
    let players = state.players(game);
    let change = transition::on_client_room_change(state.world, None, game, &players, index, room)?;
    state.changes.push(change);
    // Queue the teleport update and refresh player visibility in the new room.
    let guid = game.clients[index].guid;
    game.clients[index].unit_room = Some(room as u32);
    frame::link_unit(game, index);
    game.clients[index].teleported = Some(portal::reassign(guid, [x, y]));
    transition::update_player_path_visibility(game, None, &players, index, &mut state.walkers[index].path);
    let (rules, classes) = state.world.roster_rules()?;
    let map = state.world.map.take().expect("the new act holds the map until its area");
    let mut live = Area::with_map(rules, classes, game, &acts.players, &[], state.world.region(), map);
    live.set_level_regions(state.world.level_regions());
    live.st.resist_penalty = state.world.resist_penalty;
    live.st.combat.rules = Some((*state.world.combat).clone());
    *area = live;
    let at = [i32::from(x), i32::from(y)];
    state.act_changes.push(ActChange { frame: game.frame, client: index, level, room, at, hidden: hidden.clone(), first_change });
    Ok(format!("ClientWarpToAct to level {level} room {room} at {at:?}, {} old rooms hidden", hidden.len()))
}

/// Interact with a portal using operation 15.
fn operate_object(state: &mut Frame<'_, '_>, area: &mut Area, game: &mut Game, index: usize, guid: u32) -> io::Result<PortalRecord> {
    let walker = &state.walkers[index];
    let room = walker.path.room.ok_or_else(|| invalid("operating player without a room"))?;
    let at = walker.path.subtile().map(i32::from);
    state.world.can_operate(area.map_mut(), guid, room, at).map_err(|reason| invalid(format!("0x13 with object {guid}: {reason}")))?;
    let player_guid = game.clients[index].guid;
    if state.world.object(guid).is_some_and(|object| object.shape.operate != object_ops::operate::PORTAL) {
        return operate_world_object(state, area, game, index, guid, room);
    }
    let record_words = game.clients[index].quest_record.clone();
    let parties: Vec<(u32, u16)> = game.clients.iter().map(|client| (client.guid, client.party_id)).collect();
    let party = |guid: u32| parties.iter().find(|entry| entry.0 == guid).map(|entry| entry.1);
    // Convert frame count to milliseconds for the hostility check.
    let tick = game.frame.wrapping_mul(40);
    state.world.pull_room_seeds(area);
    let mut spawns = Vec::new();
    let outcome = state.world.operate_portal(
        &mut area.st.map, area.st.loot.as_mut(), index, player_guid, room, guid, tick, portal::Hostility::default(), &party, &record_words, false, &mut spawns,
    )?;
    state.world.push_rooms(area);
    if !spawns.is_empty() || !state.world.restored.is_empty() {
        hand_spawns(state, area, game, &spawns)?;
    }
    state.world.restore_portal_items(area, guid, game);
    let mut record = PortalRecord { frame: game.frame, client: index, step: PortalStep::Operate, objects: vec![guid], outcome: String::new() };
    let (destination, point, entered) = match outcome {
        PortalOperate::Refused(reason) => {
            area.attach_player_event_sound(game, index, portal::SOUND_REFUSED, true);
            record.outcome = format!("refused: {reason}");
            return Ok(record);
        }
        PortalOperate::Destination { room, point, entered } => (room, point, entered),
    };
    if let Some((old_level, new_level)) = entered {
        quest_portal_entry(state, area, game, index, old_level, new_level);
    }
    let Some(destination) = destination else {
        record.outcome = "no destination room".into();
        return Ok(record);
    };
    let mut point = point;
    let Some(free) = free_coords::with_neighbour_rooms(area.map_mut(), Some(destination), &mut point, portal::PLAYER_SIZE, 0x1c09, false) else {
        record.outcome = "no free destination".into();
        return Ok(record);
    };
    relocate(state, area, game, index, free, point)?;
    area.attach_player_event_sound(game, index, portal::SOUND_ENTER, false);
    // Walk toward (x + 5, y + 5), then send 0x0D to the player's own client.
    let target = [(point[0] + 5) as u16, (point[1] + 5) as u16];
    let walking = start_move(&mut state.walkers[index], area, game, index, target, true);
    let packet = ServerMessage::Cast(CastPacket::PlayerHit {
        unit_type: PLAYER_UNIT_TYPE,
        unit_id: player_guid,
        hit_class: 1,
        x: target[0],
        y: target[1],
        hit_type: 0,
        life: 0,
    })
    .encode();
    game.clients[index].queue_packet(&packet);
    let (closed, armed) = state.world.close_after_entry(area.map_mut(), index, guid);
    portal::owner_returned(area, &closed);
    let closed: Vec<_> = closed.iter().map(|p| p.guid).collect();
    record.outcome = format!("to room {free} at {point:?}, walk {walking}, closed {closed:?}{}", if armed { ", event 1 armed" } else { "" });
    Ok(record)
}

/// Operate a non-portal object. The scripted host has no keys, cursor items or trades.
fn operate_world_object(state: &mut Frame<'_, '_>, area: &mut Area, game: &mut Game, index: usize, guid: u32, room: usize) -> io::Result<PortalRecord> {
    state.world.frame = game.frame;
    let well_preview = area.well_preview(game, index);
    let mut well = None;
    let mut no_key = || false;
    let mut context = object_ops::OperateContext {
        client: index,
        player_guid: game.clients[index].guid,
        player_class: game.clients[index].class,
        hand_item: false,
        trade_busy: false,
        in_town: state.world.rooms[room].level == state.world.town_level,
        tick: game.frame.wrapping_mul(40),
        has_gem: false,
        consume_key: &mut no_key,
        apply_well_healing: &mut |heal| {
            well = Some(heal);
            well_preview.is_some_and(|preview| preview.heals(heal))
        },
    };
    // The chest/trap byte before the operate (the live trap roll), for the report.
    let byte = state.world.object(guid).map_or(0, |object| object.shrine);
    let outcome = state.world.operate_object(area.map_mut(), guid, &mut context)?;
    drop(context);
    if let Some(heal) = well.filter(|_| well_preview.is_some()) {
        for packet in area.apply_well_healing(game, index, heal) {
            game.clients[index].queue_packet(&packet);
        }
    }
    // Queue the sound for the attacker alone.
    for &sound in &outcome.sounds {
        area.attach_player_event_sound(game, index, u16::from(sound), true);
    }
    for packet in &outcome.packets {
        game.clients[index].queue_packet(packet);
    }
    // An exploding barrel checks the room's units immediately. Keep other requests in the report.
    super::object_effects::run_barrel_blasts(state.world, area, game).map_err(io::Error::from)?;
    flush_object_updates(state.world, game);
    let requests = std::mem::take(&mut state.world.object_requests);
    Ok(PortalRecord {
        frame: game.frame,
        client: index,
        step: PortalStep::Operate,
        objects: vec![guid],
        outcome: format!("operate {}: result {}, packets {:?}, requests {requests:?}, chest byte {byte}", guid, outcome.result, outcome.packets),
    })
}

/// Begin each client update with removals (0x0A) from adjacent rooms, newest first within each
/// room.
fn send_drlg_deletes(state: &mut Frame<'_, '_>, game: &mut Game, index: usize) {
    let rooms = game.clients[index].adjacent_rooms.clone();
    for room in rooms {
        let guids: Vec<u32> =
            state.world.drlg_deletes.iter().rev().filter(|entry| entry.0 == room as usize).map(|entry| entry.2).collect();
        for guid in guids {
            game.clients[index].queue_packet(&portal::WorldObject::remove_packet(guid));
            state.drlg_sends.push((game.frame, index, guid));
        }
    }
}

/// Accept the configured clients, prime and join them, run `frames` frames and shut down.
pub(crate) fn serve_world(listener: &TcpListener, config: &WorldHost, world: World<'_>) -> io::Result<WorldReport> {
    serve_world_acts(listener, config, world, None)
}

/// [`serve_world`] with a prepared destination act ([`NextAct`]).
pub(crate) fn serve_world_acts<'a>(listener: &TcpListener, config: &WorldHost, world: World<'a>, next: Option<NextAct<'a>>) -> io::Result<WorldReport> {
    serve_world_multi_acts(listener, config, world, next.into_iter().collect())
}

/// [`serve_world`] with a queue of prepared acts for multi-act tours.
pub(crate) fn serve_world_multi_acts<'a>(listener: &TcpListener, config: &WorldHost, mut world: World<'a>, next: Vec<NextAct<'a>>) -> io::Result<WorldReport> {
    let mut report = WorldReport::default();
    let mut game = Game { clients: config.clients.iter().map(|fixture| fixture.client.clone()).collect(), ..Game::default() };
    for (client, fixture) in game.clients.iter_mut().zip(&config.clients) {
        client.near_rooms_active = false;
        if let Some(unit) = client.unit.as_mut() {
            unit.position = (fixture.start[0] as u32, fixture.start[1] as u32);
        }
    }
    // Initialize quest state.
    let mut quests = config.quests.as_ref().map(|host| Quests::new(host.seed_draw, host.expansion, 0));
    let mut connections = Vec::new();
    for index in 0..config.clients.len() {
        let (stream, _) = listener.accept()?;
        stream.set_nodelay(true)?;
        let reader = stream.try_clone()?;
        let mut connection = Connection { socket: TcpClient::new(stream), reader, input: Vec::new() };
        direct::send_packet_to_client(Mode::Setup, Some(&mut connection.socket), &[0xAF, 0], None)?;
        expect_command(&mut connection.reader, &mut connection.input, 0x68)?;
        if let Some(quests) = quests.as_mut() {
            // Join quests during character load. Fixtures start with empty quest records.
            let client = &game.clients[index];
            let joining = JoiningPlayer { client: index, guid: client.guid, class: client.class, party: client.party_id, record: [0; 48], spoken: 0, intro2: u64::from(config.clients[index].saved_intro) };
            let (low, high) = config.clients[index].player.seed;
            let joined = player_join_game(quests, joining, 0, &mut Seed::from_words(low, high));
            for (to, packet) in joined.packets {
                game.clients[to].queue_packet(&packet);
            }
        }
        // Prime vitals before placing the player.
        let Client { basics, unit, queue, .. } = &mut game.clients[index];
        if let Some(unit) = unit.as_ref() {
            let unplaced = vitals::PlayerVitals { position: (0, 0), ..*unit };
            vitals::life_mana_stamina_location_update(Some(basics), &unplaced, 0, true, queue);
        }
        flush_one(&mut game, index, &mut connection.socket, &mut report)?;
        connections.push(connection);
    }
    // Place clients and reveal their rooms before the first frame. Each arrival sees previously
    // placed players.
    world.add_players(config.clients.len());
    let mut walkers: Vec<Walker> = Vec::new();
    for (index, fixture) in config.clients.iter().enumerate() {
        let connection = &mut connections[index];
        expect_command(&mut connection.reader, &mut connection.input, 0x6B)?;
        let room = world.room_at(fixture.start).ok_or_else(|| invalid("JoinAct start outside every room"))?;
        let [x, y] = fixture.start.map(|v| v as u16);
        let mut path = DynamicPath::new_player(x, y, Some(room), PLAYER_SIZE);
        path.room = Some(room);
        let life = game.clients[index]
            .unit
            .map_or(0, |unit| (i64::from(unit.hitpoints >> 8) * 100 / i64::from((unit.max_life >> 8).max(1))) as u8);
        walkers.push(Walker {
            path,
            moving: false,
            life,
            do_update: false,
            room_link: crate::unit_guids::next_room_link(),
            strength: fixture.player.strength,
            dexterity: fixture.player.dexterity,
            move_byte: MOVE_BYTE_RUN,
        });
        let players = players(&walkers, &game);
        let change = transition::on_client_room_change(&mut world, None, &mut game, &players, index, room)?;
        report.changes.push(change);
        let adjacent = game.clients[index].adjacent_rooms.clone();
        frame::place_player(&mut game, index, room as u32, adjacent);
        game.clients[index].connection_state = STATE_JOINING;
        if let (Some(quests), Some(host)) = (quests.as_mut(), config.quests.as_ref())
            && let Some(player) = quests.player_by_client(index)
        {
            quests.players[player].level = Some(quest_level(&world, &host.den_rooms, room));
            quests.players[player].room = Some(room as u32);
        }
    }

    let (rules, classes) = world.roster_rules()?;
    let players: Vec<PlayerSpec> = config.clients.iter().map(|fixture| fixture.player).collect();
    let map = world.map.take().expect("the world holds the map until the area");
    let mut area = Area::with_map(rules, classes, &game, &players, &[], world.region(), map);
    area.set_level_regions(world.level_regions());
    area.st.resist_penalty = world.resist_penalty;
    // Combat rules allow a hit to interrupt the player's run.
    area.st.combat.rules = Some((*world.combat).clone());
    let mut quest_report = QuestReport::default();
    if let (Some(mut quests), Some(host)) = (quests.take(), config.quests.as_ref()) {
        for room in 0..world.rooms.len() {
            quests.room_levels.insert(room as u32, quest_level(&world, &host.den_rooms, room));
        }
        area.set_quests(quests);
        if let Some(npc) = host.npc {
            let room = world.room_at(npc.at).ok_or_else(|| invalid("quest NPC outside every room"))?;
            if let Some(rules) = world.rules_for_new_class(npc.class)? {
                area.add_class(rules);
            }
            let spawn = SpawnSpec { guid: npc.guid, x: npc.at[0], y: npc.at[1], seed: npc.seed, room: room as u32, class: Some(npc.class), creation_level: None };
            area.add_spawns(&game, &[spawn], config.clients.len());
            quest_report.npc_spawned = true;
        }
    }
    let mut commands: Vec<Vec<(u32, QuestCommand)>> =
        config.quests.as_ref().map(|host| host.commands.clone()).unwrap_or_default();
    commands.resize(config.clients.len(), Vec::new());
    for list in &mut commands {
        list.reverse();
    }
    let mut remaining: Vec<usize> = config.clients.iter().map(|fixture| fixture.walks).collect();
    let mut steps: Vec<Vec<PortalStep>> = config.clients.iter().map(|fixture| fixture.portal.iter().rev().copied().collect()).collect();
    let mut last_step = vec![0u32; config.clients.len()];
    let mut known: Vec<Vec<(u32, u32)>> = vec![Vec::new(); config.clients.len()];
    let mut menu_seen: Vec<Option<u32>> = vec![None; config.clients.len()];
    let mut acts = Acts { next, players: players.clone() };
    let mut portal_records = Vec::new();
    report.in_game = vec![None; config.clients.len()];
    let state = RefCell::new(Frame {
        world: &mut world,
        walkers,
        intro: config.clients.iter().map(|fixture| fixture.saved_intro).collect(),
        changes: Vec::new(),
        spawned: Vec::new(),
        restored: Vec::new(),
        interrupted: Vec::new(),
        error: None,
        relocations: Vec::new(),
        drlg_sends: Vec::new(),
        act_changes: Vec::new(),
        quest: config.quests.as_ref().map(|host| QuestFrame {
            den_rooms: host.den_rooms.clone(),
            counted: Vec::new(),
            killer: host.killer,
            report: quest_report,
        }),
    });
    let mut gate = DispatchGate::default();
    let mut tick = 0u32;
    for _ in 0..config.frames {
        tick = tick.wrapping_add(flush::DISPATCH_INTERVAL_MS);
        // Incoming: the due quest commands, then one 0x03 per idle walker that still has commands.
        for index in 0..config.clients.len() {
            if game.clients[index].connection_state != STATE_IN_GAME {
                continue;
            }
            if let Some(&(at, command)) = commands[index].last() {
                if at <= game.frame {
                    commands[index].pop();
                    let connection = &mut connections[index];
                    let packet = expect_command(&mut connection.reader, &mut connection.input, command.opcode())?;
                    let guid = u32::from_le_bytes(packet[if command.opcode() == 0x31 { 1..5 } else { 5..9 }].try_into().unwrap());
                    let outcome = match command {
                        QuestCommand::Interact(_) => Some(area.npc_interact(&mut game, index, guid)),
                        QuestCommand::Cancel(_) => {
                            area.npc_cancel(&mut game, index, guid);
                            None
                        }
                        QuestCommand::Gossip(..) => {
                            area.npc_gossip(&mut game, index, guid, u16::from_le_bytes([packet[5], packet[6]]));
                            None
                        }
                    };
                    if let Some(quest) = state.borrow_mut().quest.as_mut() {
                        quest.report.commands.push((game.frame, index, command, outcome));
                    }
                }
                continue;
            }
        }
        for index in 0..config.clients.len() {
            if !commands[index].is_empty() {
                continue;
            }
            if state.borrow().walkers[index].moving || game.clients[index].connection_state != STATE_IN_GAME {
                continue;
            }
            // Let combat reactions finish before reading another run command.
            if movement_interrupted(&mut area, index) {
                continue;
            }
            let mut frame_state = state.borrow_mut();
            if remaining[index] > 0 {
                remaining[index] -= 1;
                read_walk(&mut frame_state, &mut area, &mut game, &mut connections[index], index, &mut report)?;
                continue;
            }
            let Some(&step) = steps[index].last() else { continue };
            // Answer the waypoint list at least one frame after activation and after the ten-second
            // hostility delay measured from tick zero.
            if step == PortalStep::Waypoint
                && (game.frame < last_step[index] + 2 || game.frame.wrapping_mul(40) < WAYPOINT_HOSTILE_DELAY_MS)
            {
                continue;
            }
            // A menu answers the NPC's init packet the client received.
            if let PortalStep::Menu { class } = step {
                if area.revealed_monster_of_class(index, class).is_none() {
                    continue;
                }
                let seen = *menu_seen[index].get_or_insert(game.frame);
                if game.frame < seen + 2 {
                    continue;
                }
            }
            // Walk and Operate answer an object the client received after its last scroll or
            // operate.
            if !matches!(step, PortalStep::Scroll | PortalStep::Waypoint | PortalStep::Run | PortalStep::Menu { .. })
                && !known[index].iter().any(|&(guid, at)| at > last_step[index] && frame_state.world.object(guid).is_some())
            {
                continue;
            }
            steps[index].pop();
            let record = match step {
                PortalStep::Walk | PortalStep::Run => {
                    read_walk(&mut frame_state, &mut area, &mut game, &mut connections[index], index, &mut report)?;
                    continue;
                }
                PortalStep::Scroll => {
                    let connection = &mut connections[index];
                    expect_command(&mut connection.reader, &mut connection.input, 0x20)?;
                    read_scroll(&mut frame_state, &mut area, &mut game, index)?
                }
                PortalStep::Operate => {
                    let connection = &mut connections[index];
                    let packet = expect_command(&mut connection.reader, &mut connection.input, 0x13)?;
                    let unit_type = u32::from_le_bytes(packet[1..5].try_into().unwrap());
                    let guid = u32::from_le_bytes(packet[5..9].try_into().unwrap());
                    if unit_type != u32::from(portal::UNIT_OBJECT) {
                        return Err(invalid(format!("0x13 with unit type {unit_type}, expected an object")));
                    }
                    operate_object(&mut frame_state, &mut area, &mut game, index, guid)?
                }
                PortalStep::Waypoint => {
                    let connection = &mut connections[index];
                    let packet = expect_command(&mut connection.reader, &mut connection.input, 0x49)?;
                    let guid = u32::from_le_bytes(packet[1..5].try_into().unwrap());
                    let level = u16::from_le_bytes(packet[5..7].try_into().unwrap());
                    take_waypoint(&mut frame_state, &mut area, &mut game, index, guid, level, &mut acts)?
                }
                PortalStep::Menu { .. } => {
                    let connection = &mut connections[index];
                    let packet = expect_command(&mut connection.reader, &mut connection.input, 0x38)?;
                    npc_menu(&mut frame_state, &mut area, &mut game, index, &packet, step, &mut acts)?
                }
            };
            // A warp leaves the old act's objects behind.
            if frame_state.act_changes.last().is_some_and(|change| change.frame == game.frame && change.client == index) {
                known[index].clear();
                menu_seen[index] = None;
            }
            last_step[index] = game.frame;
            portal_records.push(record);
        }
        let result = area.game_loop_with_inits(
            &mut game,
            &mut |area, game| {
                let mut frame_state = state.borrow_mut();
                if frame_state.error.is_none()
                    && let Err(error) = prepare(&mut frame_state, area, game)
                {
                    frame_state.error = Some(error);
                }
                Ok(())
            },
            &mut |st, game, room, effect| {
                let mut state = state.borrow_mut();
                if state.world.local_room(room).is_some() {
                    super::object_effects::apply_tower_chest_effect(state.world, st, game, room, effect);
                }
            },
            &mut |area, game| {
                let mut state = state.borrow_mut();
                if state.error.is_none() {
                    super::object_effects::resolve_countess_death(state.world, area, game);
                    advance_walkers(&mut state, area, game);
                }
                Ok(Vec::new())
            },
            &mut |_, _| {},
            &mut |area, game| {
                let mut state = state.borrow_mut();
                area.resolve_cain_cage(state.world, game);
                super::act45_live::tick_barricade_prisoners(state.world, area, game);
            },
            &mut |area, game| object_timers(state.borrow_mut().world, area, game),
            &mut |_, game, index| {
                send_drlg_deletes(&mut state.borrow_mut(), game, index);
                Ok(())
            },
            &mut |area, game, index| {
                let mut frame_state = state.borrow_mut();
                if frame_state.error.is_none()
                    && let Err(error) = room_change(&mut frame_state, area, game, index)
                {
                    frame_state.error = Some(error);
                }
                Ok(())
            },
            &mut |_, _, _, _| Vec::new(),
            &mut Area::retry_interact,
        );
        result?;
        if let Some(error) = state.borrow_mut().error.take() {
            return Err(error);
        }
        // Free pending deletions after processing unit update flags.
        state.borrow_mut().world.drlg_deletes.clear();
        // Run quest timers every twentieth frame after processing unit update flags.
        if config.quests.is_some() && game.frame % 20 == 0 {
            let tick_ms = area.st.ai.host_tick();
            area.process_quest_timers(&mut game, tick_ms);
            if let Some(quest) = state.borrow_mut().quest.as_mut() {
                quest.report.timer_frames.push(game.frame);
            }
        }
        // Check idle rooms every twelfth frame after processing unit update flags.
        area.with_room_retirement(&mut game, |area, frame| state.borrow_mut().world.cleanup_idle_rooms(area, frame))?;
        area.free_unused_items(game.frame);
        for (index, client) in game.clients.iter().enumerate() {
            if client.connection_state == STATE_IN_GAME && report.in_game[index].is_none() {
                report.in_game[index] = Some(game.frame);
            }
        }
        report.positions.push(
            game.clients.iter().map(|client| client.unit.map_or([0, 0], |unit| [unit.position.0 as i32, unit.position.1 as i32])).collect(),
        );
        report.monsters.push(area.monster_rooms());
        if gate.should_dispatch(tick, false) {
            area.sync_vitals_gold(&mut game);
            for index in 0..game.clients.len() {
                flush_one(&mut game, index, &mut connections[index].socket, &mut report)?;
                // The objects of the client's rooms are on its wire now.
                let frame_state = state.borrow();
                for object in &frame_state.world.objects {
                    if game.clients[index].adjacent_rooms.contains(&(object.room as u32)) {
                        known[index].retain(|entry| entry.0 != object.guid);
                        known[index].push((object.guid, game.frame));
                    }
                }
            }
        }
        report.frames += 1;
    }

    let mut frame_state = state.into_inner();
    let frame_state_quest = frame_state.quest.take().map(|quest| quest.report);
    let joins = report.changes.len();
    report.changes.extend(frame_state.changes);
    report.spawned = frame_state.spawned;
    report.restored = frame_state.restored;
    report.interrupted = frame_state.interrupted;
    report.relocations = frame_state.relocations;
    report.drlg_sends = frame_state.drlg_sends;
    report.act_changes = frame_state.act_changes;
    for change in &mut report.act_changes {
        change.first_change += joins;
    }
    report.portal = portal_records;
    report.objects = world.objects.iter().map(|object| object.guid).collect();
    report.portal_flags = world.portal_flags.clone();
    report.freed = world.freed.clone();
    report.unit_disposals = world.unit_disposals.clone();
    report.object_disposals = world.object_disposals.clone();
    report.object_restores = world.object_restores.clone();
    report.allocation = world.allocation_log.clone();
    report.near = (0..world.rooms.len()).map(|room| world.near(room).to_vec()).collect();
    report.rooms = world.rooms.iter().map(|room| (room.level, room.origin, room.size)).collect();
    report.populated = world.populated.clone();
    report.seam_links = world.seam_links.clone();
    report.seam_merges = world.seam_merges.clone();
    report.events = area.st.events.clone();
    if let Some(mut quest) = frame_state_quest {
        if let Some(quests) = area.quests() {
            quest.den_region = quests.regions.get(&LEVEL_DEN).copied().unwrap_or_default();
            quest.requests = quests.requests.clone();
            quest.unported = quests.unported.clone();
            quest.records = (0..config.clients.len())
                .map(|client| quests.player_by_client(client).map_or([0; 48], |player| quests.players[player].record))
                .collect();
        }
        report.quest = quest;
    }
    report.ai_rooms = area.ai_ext().rooms.iter().map(|(&room, live)| (room, live.town, live.near.clone(), live.seed.words())).collect();
    report.act_seeds = world
        .population
        .act
        .iter()
        .filter_map(|&room| world.population.active(room).map(|active| (room, active.seed.words())))
        .collect();

    let slots = [Some(HostedGame {
        server_token: 1,
        name: Vec::new(),
        clients: game.clients.iter().map(|client| HostedClient { client: client.client_no, save_chunks: 0 }).collect(),
        open_host: false,
    })];
    for step in control::shutdown_all_games(&slots) {
        if let ShutdownStep::Send(send) = step {
            let index = game
                .clients
                .iter()
                .position(|client| client.client_no == send.client)
                .expect("shutdown step for a hosted client");
            direct::send_packet_to_client(send.mode, Some(&mut connections[index].socket), &send.bytes, None)?;
        }
    }
    let mut sockets: Vec<(u32, &mut dyn ClientSocket)> = connections
        .iter_mut()
        .enumerate()
        .map(|(index, connection)| (index as u32 + 1, &mut connection.socket as &mut dyn ClientSocket))
        .collect();
    direct::shutdown_broadcast(&mut sockets);
    Ok(report)
}
