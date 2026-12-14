//! Run a monster area inside the TCP frame loop. Read commands, advance [`Area::game_loop`], then
//! flush each client on the 40 ms gate. Shutdown broadcasts a raw 0xB0.

use std::io::{self, Read};
use std::net::{TcpListener, TcpStream};

use crate::egress::{
    Halt,
    control::{self, HostedClient, HostedGame, ShutdownStep},
    direct::{self, ClientSocket, Mode, TcpClient},
    flush::{self, DispatchGate, FlushOutcome, GameType},
    frame::{self, Client, Game, STATE_JOINING},
    host::HostClient,
    vitals,
};
use d2_gs::{d2gs_compression::Codebook, d2gs_messages::{ClientMessage, FrameLen, c2s_frame_len}};

use super::components::MonsterRegion;
use super::live::{Area, Event, PlayerSpec, Rules, SpawnSpec};

/// A scripted client command read in the incoming phase of its frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Command {
    /// Start the left-hand attack on the specified unit (0x06).
    LeftSkillOnUnit { client: usize },
    /// Use the left skill at the supplied point (0x05).
    LeftSkillOnLocation { client: usize },
    /// Use or repeat a right-hand skill at a point (0x0C or 0x0F).
    RightSkillOnLocation { client: usize, opcode: u8 },
    /// Use a right-hand skill on a unit, including shift and repeat variants.
    RightSkillOnUnit { client: usize, opcode: u8 },
    /// Select a skill by hand and item ID (0x3C). Bit 0x8000 indicates the left hand.
    SelectSkill { client: usize },
    /// Interact or pick up an item using unit type, ID and cursor flag (0x16).
    Interact { client: usize },
    /// Drink a belt item using the item ID and hireling flag (0x26).
    UseBelt { client: usize },
    /// Request resurrection with opcode 0x41 alone.
    Resurrect { client: usize },
    /// Read the client's cursor or body-location item message `opcode` (0x18, 0x1A, 0x1B,
    /// 0x1C or 0x1D) and run it ([`super::live::Area::move_item`]).
    MoveItem { client: usize, opcode: u8 },
    /// Queue a fixture unit message without a client packet.
    Queue { unit: super::ai::UnitId, message: super::unit_queue::QueuedMsg },
    /// Apply a timed state from `source` to `target` without a client packet.
    TimedState { source: super::ai::UnitId, target: super::ai::UnitId, state: u32, frames: i32 },
    /// Fixture producer (no client packet): hover text on a unit that expires after `frames`.
    HoverText { unit: super::ai::UnitId, frames: u32 },
    /// Fixture producer (no client packet): `unit` becomes the client's hireling.
    Hire { client: usize, unit: super::ai::UnitId },
    /// Spawn a fixture monster during the object timer phase without a client packet.
    Spawn { spawn: SpawnSpec },
    /// Trigger player death without a client packet.
    PlayerDeath { unit: super::ai::UnitId },
}

/// The loot side of the area: the shared tables, the forced seed of the item stream and
/// ground items present at the start (`(code, x, y, room, gold)`).
#[derive(Clone)]
pub(crate) struct LootConfig {
    pub(crate) data: std::sync::Arc<crate::item::ground::LootData>,
    pub(crate) forced_seed: u32,
    pub(crate) ground: Vec<([u8; 4], i32, i32, u32, Option<i32>)>,
    /// Per client the decoded player list and gold of its save, restored before the first
    /// frame (`crate::item::save`).
    pub(crate) carried: Vec<(usize, Vec<d2_items::item_codec::Item>, i32)>,
}

/// Configuration of [`serve_encounter`].
#[derive(Clone)]
pub(crate) struct EncounterHost {
    pub(crate) clients: Vec<HostClient>,
    pub(crate) players: Vec<PlayerSpec>,
    pub(crate) spawns: Vec<SpawnSpec>,
    pub(crate) rules: Rules,
    pub(crate) frames: u32,
    pub(crate) huffman: bool,
    /// `(frame, command)`: read before the game loop of the iteration that starts at `frame`.
    pub(crate) commands: Vec<(u32, Command)>,
    pub(crate) loot: Option<LootConfig>,
}

/// What the host did, for assertions next to the wire.
#[derive(Clone, Debug, Default)]
pub(crate) struct EncounterReport {
    pub(crate) frames: u32,
    pub(crate) flushes: Vec<(usize, FlushOutcome)>,
    pub(crate) events: Vec<Event>,
    pub(crate) final_hitpoints: Vec<i32>,
    pub(crate) final_experience: Vec<u32>,
    /// `(guid, mode, hitpoints, max hitpoints)` per monster at the end (8.8 fixed point).
    pub(crate) monsters: Vec<(u32, u32, i32, i32)>,
    /// Ground items at the end: `(guid, class id, x, y)`.
    pub(crate) ground_items: Vec<(u32, i32, i32, i32)>,
    /// The quality of each ground item at the end: `(guid, quality)`.
    pub(crate) ground_qualities: Vec<(u32, i32)>,
    /// Ground item guids placed from [`LootConfig::ground`], in order.
    pub(crate) placed: Vec<u32>,
    /// Carried items per client at the end: `(client, guid, class id, mode, x, y)`, and gold.
    pub(crate) carried: Vec<(usize, u32, i32, u8, i32, i32)>,
    pub(crate) gold: Vec<(usize, i32)>,
    /// `(frame, client, status)` of each 0x16.
    pub(crate) interactions: Vec<(u32, usize, crate::item::pickup::Status)>,
    /// `(frame, client, status)` of each 0x26.
    pub(crate) belt_uses: Vec<(u32, usize, crate::item::pickup::Status)>,
    /// `(frame, client, opcode, status)` of each [`Command::MoveItem`].
    pub(crate) item_moves: Vec<(u32, usize, u8, crate::item::pickup::Status)>,
    /// `(frame, client, status)` of each 0x3C with loot.
    pub(crate) skill_selects: Vec<(u32, usize, crate::item::pickup::Status)>,
    /// Mana per client at the end (8.8 fixed point).
    pub(crate) final_mana: Vec<i32>,
    /// Player inventory serialized for each departing client.
    pub(crate) saved_lists: Vec<(usize, Vec<u8>)>,
    /// The player combat's missile log (`super::live::combat`).
    pub(crate) missiles: Vec<super::live::combat::MissileEvent>,
    /// The dead bodies, depleted-stack reloads and host requests of the player combat
    /// (`super::live::combat::death_tail`).
    pub(crate) corpses: Vec<super::live::combat::death_tail::Corpse>,
    pub(crate) reloads: Vec<super::live::combat::skill_cast::Reload>,
    pub(crate) death: super::live::combat::death_tail::DeathRequests,
    /// `(frame, client, position, stamina)` after each frame whose player position or stamina
    /// changed.
    pub(crate) tracks: Vec<(u32, usize, (u32, u32), i32)>,
    /// Record frame, GUID and position whenever a monster or summon moves.
    pub(crate) summon_tracks: Vec<(u32, u32, (i32, i32))>,
    /// The Sorceress skill log (`super::live::combat::skill_sor`).
    pub(crate) sorc: Vec<super::live::combat::skill_sor::SorcEvent>,
    /// Paladin skill events.
    pub(crate) pal: Vec<super::live::combat::skill_pal::PalEvent>,
    /// The Druid skill log and summon requests (`super::live::combat::skill_druid`).
    pub(crate) druid: Vec<super::live::combat::skill_druid::DruidEvent>,
    pub(crate) summons: Vec<super::live::combat::skill_druid::SummonRequest>,
    /// The Barbarian skill log (`super::live::combat::skill_bar`).
    pub(crate) barb: Vec<super::live::combat::skill_bar::BarbEvent>,
    /// The Assassin skill log and trap / shadow requests (`super::live::combat::skill_ass`).
    pub(crate) ass: Vec<super::live::combat::skill_ass::AssEvent>,
    pub(crate) ass_summons: Vec<super::live::combat::skill_druid::SummonRequest>,
    /// The run-time summons (`super::live::combat::summon`).
    pub(crate) summon_log: Vec<super::live::combat::summon::SummonEvent>,
    /// The Necromancer skill log (`super::live::combat::skill_nec`).
    pub(crate) nec: Vec<super::live::combat::skill_nec::NecEvent>,
    /// The poison log (`super::live::combat::poison`).
    pub(crate) poison_log: Vec<super::live::combat::poison::PoisonEvent>,
    /// Equipped monster items and their stat totals.
    pub(crate) monster_equipment: Vec<(super::ai::UnitId, Vec<crate::item::generate::Item>)>,
    pub(crate) monster_item_stats: Vec<(super::ai::UnitId, std::collections::BTreeMap<u32, i32>)>,
    /// The ground items the Telekinesis pickups took (`(client, guid)`).
    pub(crate) telekinesis_picks: Vec<(usize, u32)>,
    /// Amazon missile log (`super::live::combat::skill_ama`).
    pub(crate) ama: Vec<super::live::combat::skill_ama::AmaEvent>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Read a complete client packet.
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

/// Check the incoming command against the script.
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

/// Flush one client without a player position update.
fn flush_one(
    game: &mut Game,
    index: usize,
    socket: &mut TcpClient,
    codebook: Option<&Codebook>,
    report: &mut EncounterReport,
) -> Result<(), Halt> {
    let frame_no = game.frame;
    let client = &mut game.clients[index];
    let state = client.connection_state;
    let Client { queue, room_ticker, basics, unit, .. } = client;
    let mut status = |queue: &mut _| {
        vitals::send_player_vital_stats(room_ticker, basics, unit.as_ref(), frame_no as i32, queue);
    };
    let mut send_halt = None;
    let mut send = |bytes: &[u8]| match direct::send_packet_to_client(
        Mode::InGame,
        Some(socket as &mut dyn ClientSocket),
        bytes,
        codebook,
    ) {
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

fn join_act(game: &mut Game, config: &EncounterHost, index: usize, connection: &mut Connection) -> io::Result<()> {
    expect_command(&mut connection.reader, &mut connection.input, 0x6B)?;
    let fixture = &config.clients[index];
    frame::place_player(game, index, fixture.room, fixture.adjacent_rooms.clone());
    game.clients[index].connection_state = STATE_JOINING;
    Ok(())
}

/// Accept the configured clients, prime and join them, run `frames` frames of the area and
/// shut down.
pub(crate) fn serve_encounter(listener: &TcpListener, config: &EncounterHost) -> io::Result<EncounterReport> {
    serve_encounter_with(listener, config, |_| {})
}

/// [`serve_encounter`] with `setup` run on the area before the first frame (the player combat
/// rows and equipment of a scenario).
pub(crate) fn serve_encounter_with(
    listener: &TcpListener,
    config: &EncounterHost,
    setup: impl FnOnce(&mut Area),
) -> io::Result<EncounterReport> {
    serve_level_encounter(listener, config, Vec::new(), MonsterRegion::default(), setup)
}

/// [`serve_encounter_with`] with additional monster classes and a level roster.
pub(crate) fn serve_level_encounter(
    listener: &TcpListener,
    config: &EncounterHost,
    classes: Vec<Rules>,
    region: MonsterRegion,
    setup: impl FnOnce(&mut Area),
) -> io::Result<EncounterReport> {
    let codebook = config.huffman.then(Codebook::default);
    let codebook = codebook.as_ref();
    let mut report = EncounterReport::default();
    let mut game = Game {
        clients: config.clients.iter().map(|fixture| fixture.client.clone()).collect(),
        ..Game::default()
    };
    let mut connections = Vec::new();
    for index in 0..config.clients.len() {
        let (stream, _) = listener.accept()?;
        stream.set_nodelay(true)?;
        let reader = stream.try_clone()?;
        let mut connection = Connection { socket: TcpClient::new(stream), reader, input: Vec::new() };
        direct::send_packet_to_client(
            Mode::Setup,
            Some(&mut connection.socket),
            &[0xAF, u8::from(config.huffman)],
            codebook,
        )?;
        expect_command(&mut connection.reader, &mut connection.input, 0x68)?;
        let fixture = &config.clients[index];
        let Client { basics, unit, queue, .. } = &mut game.clients[index];
        if let Some(unit) = fixture.prime.as_ref().or(unit.as_ref()) {
            vitals::life_mana_stamina_location_update(Some(basics), unit, 0, true, queue);
        }
        flush_one(&mut game, index, &mut connection.socket, codebook, &mut report)?;
        connections.push(connection);
    }
    for index in 0..config.clients.len() {
        if config.clients[index].join_frame == 0 {
            join_act(&mut game, config, index, &mut connections[index])?;
        }
    }

    let loot = config.loot.as_ref().map(|loot| crate::item::ground::Loot::new(std::sync::Arc::clone(&loot.data), loot.forced_seed));
    let mut area = Area::build(config.rules.clone(), classes, &game, &config.players, &config.spawns, region, None, loot);
    if let (Some(loot), Some(state)) = (&config.loot, &mut area.st.loot) {
        for &(code, x, y, room, gold) in &loot.ground {
            let guid = state.place(&mut area.st.map, code, (x, y), room, config.rules.expansion, gold).ok_or_else(|| invalid("unplaceable ground item"))?;
            report.placed.push(guid);
        }
        for (client, records, gold) in &loot.carried {
            state.restore_carried(*client, records, *gold);
        }
    }
    setup(&mut area);
    let mut gate = DispatchGate::default();
    let mut tick = 0u32;
    for _ in 0..config.frames {
        tick = tick.wrapping_add(flush::DISPATCH_INTERVAL_MS);
        for index in 0..config.clients.len() {
            let join = config.clients[index].join_frame;
            if join != 0 && join == game.frame {
                join_act(&mut game, config, index, &mut connections[index])?;
            }
        }
        for &(at, command) in &config.commands {
            if at != game.frame {
                continue;
            }
            match command {
                Command::LeftSkillOnUnit { client } => {
                    let connection = &mut connections[client];
                    // Packet 0x06 carries a 32-bit unit type and ID.
                    let packet = expect_command(&mut connection.reader, &mut connection.input, 0x06)?;
                    let unit_type = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte 0x06"));
                    let unit_id = u32::from_le_bytes(packet[5..9].try_into().expect("9-byte 0x06"));
                    if let Some(request) = area.player_attack_hand(&game, client, packet[0], unit_type, unit_id) {
                        crate::item::walk::start_skill(&mut area, &mut game, request);
                    }
                }
                Command::LeftSkillOnLocation { client } => {
                    let connection = &mut connections[client];
                    // Packet 0x05 carries two 16-bit coordinates.
                    let packet = expect_command(&mut connection.reader, &mut connection.input, 0x05)?;
                    let x = u16::from_le_bytes([packet[1], packet[2]]);
                    let y = u16::from_le_bytes([packet[3], packet[4]]);
                    area.player_skill_at(&game, client, i32::from(x), i32::from(y));
                }
                Command::RightSkillOnLocation { client, opcode } => {
                    let connection = &mut connections[client];
                    let packet = expect_command(&mut connection.reader, &mut connection.input, opcode)?;
                    let x = u16::from_le_bytes([packet[1], packet[2]]);
                    let y = u16::from_le_bytes([packet[3], packet[4]]);
                    area.player_right_skill_at(&game, client, i32::from(x), i32::from(y));
                }
                Command::RightSkillOnUnit { client, opcode } => {
                    let connection = &mut connections[client];
                    let packet = expect_command(&mut connection.reader, &mut connection.input, opcode)?;
                    let unit_type = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte right skill on unit"));
                    let unit_id = u32::from_le_bytes(packet[5..9].try_into().expect("9-byte right skill on unit"));
                    if let Some(request) = area.player_attack_hand(&game, client, opcode, unit_type, unit_id) {
                        crate::item::walk::start_skill(&mut area, &mut game, request);
                    }
                }
                Command::SelectSkill { client } => {
                    let connection = &mut connections[client];
                    // Packet 0x3C carries skill and hand words followed by the item ID.
                    let packet = expect_command(&mut connection.reader, &mut connection.input, 0x3C)?;
                    if let Some(status) = area.select_skill_packet(&mut game, client, &packet) {
                        report.skill_selects.push((game.frame, client, status));
                    }
                }
                Command::Interact { client } => {
                    let connection = &mut connections[client];
                    // Packet 0x16 carries unit type, ID and cursor flag in three 32-bit fields.
                    let packet = expect_command(&mut connection.reader, &mut connection.input, 0x16)?;
                    let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("13-byte 0x16"));
                    if let Some(status) = area.interact(&mut game, client, word(1), word(5), word(9) != 0) {
                        report.interactions.push((game.frame, client, status));
                    }
                }
                Command::UseBelt { client } => {
                    let connection = &mut connections[client];
                    // Packet 0x26 carries an item ID, hireling flag and unused word in three 32-bit
                    // fields.
                    let packet = expect_command(&mut connection.reader, &mut connection.input, 0x26)?;
                    let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("13-byte 0x26"));
                    // Reject item use packets of any size other than 13 bytes.
                    if packet.len() != 0xD {
                        report.belt_uses.push((game.frame, client, crate::item::pickup::Status::BadParams));
                    } else if let Some(status) = area.use_belt(&mut game, client, word(1), word(5) != 0) {
                        report.belt_uses.push((game.frame, client, status));
                    }
                }
                Command::MoveItem { client, opcode } => {
                    let connection = &mut connections[client];
                    let packet = expect_command(&mut connection.reader, &mut connection.input, opcode)?;
                    if let Some(status) = area.move_item(&mut game, client, &packet) {
                        report.item_moves.push((game.frame, client, opcode, status));
                    }
                }
                Command::Resurrect { client } => {
                    let connection = &mut connections[client];
                    let packet = expect_command(&mut connection.reader, &mut connection.input, 0x41)?;
                    area.resurrect(&mut game, client, packet.len());
                }
                Command::Queue { unit, message } => area.queue_message(unit, message),
                Command::TimedState { source, target, state, frames } => area.timed_state(source, target, state, frames),
                Command::HoverText { unit, frames } => area.set_hover_text(unit, game.frame.wrapping_add(frames)),
                Command::Hire { client, unit } => area.hire(client, unit),
                Command::Spawn { .. } => {}
                Command::PlayerDeath { unit } => area.player_death(unit),
            }
        }
        let spawns: Vec<SpawnSpec> = config
            .commands
            .iter()
            .filter_map(|&(at, command)| match command {
                Command::Spawn { spawn } if at == game.frame => Some(spawn),
                _ => None,
            })
            .collect();
        let players = config.players.len();
        if spawns.is_empty() {
            area.game_loop(&mut game)?;
        } else {
            area.game_loop_with_objects(
                &mut game,
                &mut |_, _| Ok(()),
                &mut |_, _, _, _| {},
                &mut |area, game| {
                    area.add_spawns(game, &spawns, players);
                    Ok(())
                },
                &mut |_, _| Ok(()),
                &mut |_, _, _| Ok(()),
            )?;
            area.free_unused_items(game.frame);
        }
        if gate.should_dispatch(tick, false) {
            area.sync_vitals_gold(&mut game);
            for index in 0..game.clients.len() {
                flush_one(&mut game, index, &mut connections[index].socket, codebook, &mut report)?;
            }
        }
        for (index, client) in game.clients.iter().enumerate() {
            let Some(vitals) = client.unit else { continue };
            let entry = (game.frame, index, vitals.position, vitals.stamina);
            if !report.tracks.iter().rev().find(|t| t.1 == index).is_some_and(|t| (t.2, t.3) == (entry.2, entry.3)) {
                report.tracks.push(entry);
            }
        }
        for u in area.st.units.iter().filter(|u| u.kind == super::ai::UNIT_MONSTER) {
            if !report.summon_tracks.iter().rev().find(|t| t.1 == u.guid).is_some_and(|t| t.2 == u.pos) {
                report.summon_tracks.push((game.frame, u.guid, u.pos));
            }
        }
        report.frames += 1;
    }

    report.events = area.st.events.clone();
    report.missiles = area.st.combat.events.clone();
    report.sorc = area.st.combat.sorc.log.clone();
    report.pal = area.st.combat.pal.log.clone();
    report.druid = area.st.combat.druid.log.clone();
    report.summons = area.st.combat.druid.summons.clone();
    report.barb = area.st.combat.barb.log.clone();
    report.ass = area.st.combat.ass.log.clone();
    report.ass_summons = area.st.combat.ass.summons.clone();
    report.summon_log = area.st.combat.summon.log.clone();
    report.nec = area.st.combat.nec_log.clone();
    report.poison_log = area.st.combat.summon.poison_log.clone();
    report.monster_equipment = area.st.combat.summon.equipment.iter().map(|(u, items)| (*u, items.clone())).collect();
    report.monster_item_stats = area.st.units.iter().filter(|u| !u.item_stats.is_empty()).map(|u| (u.id, u.item_stats.clone())).collect();
    report.telekinesis_picks = area.st.combat.summon.telekinesis_done.clone();
    report.ama = area.st.combat.ama_log.clone();
    report.corpses = area.st.combat.corpses.clone();
    report.reloads = area.st.combat.reloads.clone();
    report.death = area.st.combat.death.clone();
    report.final_hitpoints = game.clients.iter().map(|client| client.unit.map_or(0, |unit| unit.hitpoints)).collect();
    report.final_mana = game.clients.iter().map(|client| client.unit.map_or(0, |unit| unit.mana)).collect();
    report.final_experience = game.clients.iter().map(|client| client.unit.map_or(0, |unit| unit.experience)).collect();
    report.monsters = area
        .st
        .units
        .iter()
        .filter(|unit| unit.kind == super::ai::UNIT_MONSTER)
        .map(|unit| (unit.guid, unit.mode, area.monster_hitpoints(unit.id), area.monster_max_hitpoints(unit.id)))
        .collect();
    if let Some(loot) = area.st.loot.as_mut() {
        let clients: Vec<usize> = loot.inventories.iter().map(|inventory| inventory.client).collect();
        report.saved_lists = clients.into_iter().map(|client| (client, loot.carried_item_list(client))).collect();
    }
    if let Some(loot) = area.st.loot.as_ref() {
        report.ground_items = loot.items.iter().map(|g| (g.item.guid, g.item.class_id, g.item.pos.0, g.item.pos.1)).collect();
        report.ground_qualities = loot.items.iter().map(|g| (g.item.guid, g.item.quality)).collect();
        for inventory in &loot.inventories {
            report.gold.push((inventory.client, inventory.gold));
            for item in &inventory.items {
                report.carried.push((inventory.client, item.guid, item.class_id, item.mode, item.pos.0, item.pos.1));
            }
        }
    }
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
            direct::send_packet_to_client(send.mode, Some(&mut connections[index].socket), &send.bytes, codebook)?;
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
