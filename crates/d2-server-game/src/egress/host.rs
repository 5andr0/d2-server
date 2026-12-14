//! Multi-client TCP host for scripted frame updates (`d2-server serve-egress`).
//!
//! Each iteration advances virtual time by 40 ms, reads incoming packets, runs one frame and
//! flushes clients in list order. Shutdown processes all games before broadcasting the final
//! byte.
//!
//! Accept clients in connection order. On 0x68, force and flush an initial vitals update. Read
//! 0x6B at the configured frame, place the unit, schedule regeneration for the next frame and
//! enter connection state 3. The session handles pre-join assignments, act records and items.
//! Fixtures schedule overhead commands (0x14) and apply kills, deaths and relationship changes
//! after player timers.

use std::fmt::Write as _;
use std::io::{self, Read};
use std::net::{TcpListener, TcpStream};

use d2_gs::{d2gs_compression::Codebook, d2gs_messages::{ClientMessage, FrameLen, c2s_frame_len}};

use super::{
    Halt,
    control::{self, HostedClient, HostedGame, ShutdownStep},
    direct::{self, ClientSocket, Mode, TcpClient},
    flush::{self, DispatchGate, FlushOutcome, GameType},
    frame::{self, ArenaTxt, Client, Combatant, Game, STATE_JOINING},
    nearby::{self, NearUnit, UNIT_PLAYER},
    overhead,
    vitals::{self, PlayerVitals},
};

/// One client of a [`FrameHost`].
#[derive(Clone, Default)]
pub struct HostClient {
    /// The client with its unit, pending stats, pet list and corpses.
    pub client: Client,
    /// Vitals before room placement. Fall back to [`Client::unit`] when omitted.
    pub prime: Option<PlayerVitals>,
    /// The game frame at which the host reads this client's 0x6B (0: before the first frame).
    pub join_frame: u32,
    /// The room the placement puts the unit in and that room's adjacent rooms.
    pub room: u32,
    pub adjacent_rooms: Vec<u32>,
}

/// A scripted game event applied after player timers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostEvent {
    /// Read and handle the client's next overhead command (0x14).
    Overhead { client: usize },
    /// Apply arena scoring for a kill.
    Kill {
        killer: Combatant,
        victim: Combatant,
    },
    /// Set the client's death flag (bit 2).
    Dead { client: usize, dead: bool },
    /// Set the relationship flags in `client`'s entry for `other`.
    Relation {
        client: usize,
        other: usize,
        flags: u32,
    },
}

/// Configuration of [`serve_frame_host`].
#[derive(Clone, Default)]
pub struct FrameHost {
    pub clients: Vec<HostClient>,
    /// Frames to run after the first client's 0x6B.
    pub frames: u32,
    /// `af 01` and Huffman frames when set; `af 00` and raw packets otherwise.
    pub huffman: bool,
    /// Include nearby positions during status updates. Disabled by default.
    pub player_pos: bool,
    pub arena: ArenaTxt,
    /// `(frame, event)` in application order.
    pub events: Vec<(u32, HostEvent)>,
}

/// What the host did, for assertions next to the wire.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameReport {
    pub frames: u32,
    /// Client and outcome for each queue flush.
    pub flushes: Vec<(usize, FlushOutcome)>,
    /// `(client, frame)` of each vitals evaluation that reset the room ticker.
    pub vitals_evaluations: Vec<(usize, u32)>,
    /// Final arena scores per client.
    pub scores: Vec<i32>,
    pub final_hitpoints: Vec<i32>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Read one complete client packet (client packets are never compressed).
fn read_client_packet(stream: &mut impl Read, input: &mut Vec<u8>) -> io::Result<Vec<u8>> {
    loop {
        match c2s_frame_len(input) {
            FrameLen::Complete(size) if input.len() >= size => {
                return Ok(input.drain(..size).collect());
            }
            FrameLen::Unsupported => {
                return Err(invalid(format!("unsupported opcode {:#04x}", input[0])));
            }
            FrameLen::Complete(_) | FrameLen::Incomplete => {}
        }
        let mut chunk = [0; 512];
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "client closed before its scripted command",
            ));
        }
        input.extend_from_slice(&chunk[..read]);
    }
}

fn expect_command(
    stream: &mut impl Read,
    input: &mut Vec<u8>,
    opcode: u8,
) -> io::Result<Vec<u8>> {
    let packet = read_client_packet(stream, input)?;
    if packet[0] != opcode {
        return Err(invalid(format!(
            "expected {opcode:#04x}, got {:#04x}",
            packet[0]
        )));
    }
    ClientMessage::decode(&packet).map_err(|error| invalid(error.to_string()))?;
    Ok(packet)
}

struct Connection {
    socket: TcpClient,
    reader: TcpStream,
    input: Vec<u8>,
}

/// Walk adjacent rooms in the recipient's order. Each placement prepends the player to its
/// room, so equal-distance candidates depend on join order, including delayed joins.
fn nearby_players(game: &Game, index: usize, placed: &[usize]) -> Vec<NearUnit> {
    let mut units = Vec::new();
    for &room in &game.clients[index].adjacent_rooms {
        for &other in placed.iter().rev() {
            let client = &game.clients[other];
            if client.current_unit_room() != Some(room) {
                continue;
            }
            let Some(unit) = &client.unit else { continue };
            units.push(NearUnit {
                unit_type: UNIT_PLAYER,
                guid: client.guid,
                x: unit.position.0 as i32,
                y: unit.position.1 as i32,
            });
        }
    }
    units
}

/// Flush the client's queue in mode 1 with vitals and optional nearby positions.
fn flush_one(
    game: &mut Game,
    index: usize,
    socket: &mut TcpClient,
    codebook: Option<&Codebook>,
    nearby_order: Option<&[usize]>,
    report: &mut FrameReport,
) -> Result<(), Halt> {
    let frame_no = game.frame;
    let units = nearby_order
        .filter(|_| game.clients[index].room_ticker >= 10 && game.clients[index].queue.has_dispatch_head())
        .map(|placed| nearby_players(game, index, placed));
    let client = &mut game.clients[index];
    let state = client.connection_state;
    let Client {
        queue,
        room_ticker,
        basics,
        unit,
        ..
    } = client;
    let mut halt = None;
    let mut evaluated = false;
    let mut status = |queue: &mut _| {
        if let Some(units) = &units {
            let player = unit
                .as_ref()
                .map(|unit| (unit.position.0 as i32, unit.position.1 as i32));
            if let Err(error) = nearby::send_nearby_unit_positions(queue, *room_ticker, player, units) {
                halt = Some(error);
            }
        }
        let before = *room_ticker;
        vitals::send_player_vital_stats(room_ticker, basics, unit.as_ref(), frame_no as i32, queue);
        evaluated = before != 0 && *room_ticker == 0;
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
    if let Some(error) = halt.or(send_halt) {
        return Err(error);
    }
    if evaluated {
        report.vitals_evaluations.push((index, frame_no));
    }
    // The scripted report records dispatch counts without the multi-peer writer marker.
    report.flushes.push((index, FlushOutcome { load_complete: false, ..outcome }));
    Ok(())
}

fn join_act(
    game: &mut Game,
    config: &FrameHost,
    index: usize,
    connection: &mut Connection,
    placed: &mut Vec<usize>,
) -> io::Result<()> {
    expect_command(&mut connection.reader, &mut connection.input, 0x6B)?;
    let fixture = &config.clients[index];
    frame::place_player(game, index, fixture.room, fixture.adjacent_rooms.clone());
    placed.push(index);
    game.clients[index].connection_state = STATE_JOINING;
    Ok(())
}

fn apply_event(game: &mut Game, event: HostEvent, connections: &mut [Connection]) -> io::Result<()> {
    match event {
        HostEvent::Overhead { client } => {
            let connection = &mut connections[client];
            let packet = expect_command(&mut connection.reader, &mut connection.input, 0x14)?;
            overhead::overhead_message(game, client, &packet);
        }
        HostEvent::Kill { killer, victim } => frame::arena_kill_handler(game, killer, victim),
        HostEvent::Dead { client, dead } => game.clients[client].dead = dead,
        HostEvent::Relation {
            client,
            other,
            flags,
        } => {
            let guid = game.clients[other].guid;
            if let Some(entry) = game.clients[client]
                .player_list
                .iter_mut()
                .find(|entry| entry.guid == guid)
            {
                entry.relationship_flags = flags;
            }
        }
    }
    Ok(())
}

/// Accept the configured clients, prime them, run `frames` frames and shut down.
pub fn serve_frame_host(listener: &TcpListener, config: &FrameHost) -> io::Result<FrameReport> {
    let codebook = config.huffman.then(Codebook::default);
    let codebook = codebook.as_ref();
    let mut report = FrameReport::default();
    let mut game = Game {
        clients: config.clients.iter().map(|fixture| fixture.client.clone()).collect(),
        arena: config.arena,
        ..Game::default()
    };
    let mut connections = Vec::new();
    for index in 0..config.clients.len() {
        let (stream, _) = listener.accept()?;
        stream.set_nodelay(true)?;
        let reader = stream.try_clone()?;
        let mut connection = Connection {
            socket: TcpClient::new(stream),
            reader,
            input: Vec::new(),
        };
        direct::send_packet_to_client(
            Mode::Setup,
            Some(&mut connection.socket),
            &[0xAF, u8::from(config.huffman)],
            codebook,
        )?;
        expect_command(&mut connection.reader, &mut connection.input, 0x68)?;
        let fixture = &config.clients[index];
        let Client {
            basics,
            unit,
            queue,
            ..
        } = &mut game.clients[index];
        if let Some(unit) = fixture.prime.as_ref().or(unit.as_ref()) {
            vitals::life_mana_stamina_location_update(Some(basics), unit, 0, true, queue);
        }
        flush_one(&mut game, index, &mut connection.socket, codebook, None, &mut report)?;
        connections.push(connection);
    }
    let mut placed = Vec::new();
    for index in 0..config.clients.len() {
        if config.clients[index].join_frame == 0 {
            join_act(&mut game, config, index, &mut connections[index], &mut placed)?;
        }
    }

    let mut gate = DispatchGate::default();
    let mut tick = 0u32;
    for _ in 0..config.frames {
        tick = tick.wrapping_add(flush::DISPATCH_INTERVAL_MS);
        // Incoming packets of this iteration: the 0x6B the fixture schedules for this frame.
        for index in 0..config.clients.len() {
            let join = config.clients[index].join_frame;
            if join != 0 && join == game.frame {
                join_act(&mut game, config, index, &mut connections[index], &mut placed)?;
            }
        }
        game.frame = game.frame.wrapping_add(1);
        frame::dispatch_player_timers(&mut game);
        for &(at, event) in &config.events {
            if at == game.frame {
                apply_event(&mut game, event, &mut connections)?;
            }
        }
        frame::update_clients(&mut game)?;
        frame::process_unit_update_flags(&mut game);
        if gate.should_dispatch(tick, false) {
            for index in 0..game.clients.len() {
                flush_one(
                    &mut game,
                    index,
                    &mut connections[index].socket,
                    codebook,
                    config.player_pos.then_some(placed.as_slice()),
                    &mut report,
                )?;
            }
        }
        report.frames += 1;
    }

    report.scores = game.clients.iter().map(|client| client.score).collect();
    report.final_hitpoints = game
        .clients
        .iter()
        .map(|client| client.unit.map_or(0, |unit| unit.hitpoints))
        .collect();
    let slots = [Some(HostedGame {
        server_token: 1,
        name: Vec::new(),
        clients: game
            .clients
            .iter()
            .map(|client| HostedClient {
                client: client.client_no,
                save_chunks: 0,
            })
            .collect(),
        open_host: false,
    })];
    for step in control::shutdown_all_games(&slots) {
        if let ShutdownStep::Send(send) = step {
            let index = game
                .clients
                .iter()
                .position(|client| client.client_no == send.client)
                .expect("shutdown step for a hosted client");
            direct::send_packet_to_client(
                send.mode,
                Some(&mut connections[index].socket),
                &send.bytes,
                codebook,
            )?;
        }
    }
    // Assign tokens from 1 in accept order.
    let mut sockets: Vec<(u32, &mut dyn ClientSocket)> = connections
        .iter_mut()
        .enumerate()
        .map(|(index, connection)| (index as u32 + 1, &mut connection.socket as &mut dyn ClientSocket))
        .collect();
    direct::shutdown_broadcast(&mut sockets);
    Ok(report)
}

// ---- fixture and report text ----

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> io::Result<Vec<u8>> {
    if text == "-" {
        return Ok(Vec::new());
    }
    if text.len() % 2 != 0 {
        return Err(invalid(format!("odd hex length in {text:?}")));
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(|error| invalid(error.to_string())))
        .collect()
}

fn number<T: std::str::FromStr>(field: Option<&str>, name: &str) -> io::Result<T> {
    field
        .ok_or_else(|| invalid(format!("missing {name}")))?
        .parse()
        .map_err(|_| invalid(format!("invalid {name}")))
}

fn combatant(text: &str) -> io::Result<Combatant> {
    match text {
        "M" => Ok(Combatant::Monster),
        player => Ok(Combatant::Player(number(player.strip_prefix('P'), "player")?)),
    }
}

fn combatant_text(combatant: Combatant) -> String {
    match combatant {
        Combatant::Monster => "M".to_owned(),
        Combatant::Player(index) => format!("P{index}"),
    }
}

fn vitals_text(unit: &PlayerVitals) -> String {
    let sp1 = unit
        .path_sp1
        .map_or_else(|| "- -".to_owned(), |(x, y)| format!("{x} {y}"));
    format!(
        "{} {} {} {} {} {} {} {} {} {} {} {} {sp1}",
        unit.hitpoints,
        unit.max_life,
        unit.mana,
        unit.max_mana,
        unit.stamina,
        unit.max_stamina,
        unit.gold,
        unit.experience,
        unit.hpregen,
        unit.last_sent_hp_pct,
        unit.position.0,
        unit.position.1,
    )
}

fn parse_vitals<'a>(mut fields: impl Iterator<Item = &'a str>) -> io::Result<PlayerVitals> {
    let mut unit = PlayerVitals {
        hitpoints: number(fields.next(), "hitpoints")?,
        max_life: number(fields.next(), "max_life")?,
        mana: number(fields.next(), "mana")?,
        max_mana: number(fields.next(), "max_mana")?,
        stamina: number(fields.next(), "stamina")?,
        max_stamina: number(fields.next(), "max_stamina")?,
        gold: number(fields.next(), "gold")?,
        experience: number(fields.next(), "experience")?,
        hpregen: number(fields.next(), "hpregen")?,
        last_sent_hp_pct: number(fields.next(), "last_sent_hp_pct")?,
        ..PlayerVitals::default()
    };
    unit.position = (number(fields.next(), "x")?, number(fields.next(), "y")?);
    let (sx, sy) = (fields.next(), fields.next());
    if sx != Some("-") {
        unit.path_sp1 = Some((number(sx, "sp1 x")?, number(sy, "sp1 y")?));
    }
    Ok(unit)
}

impl FrameHost {
    /// The fixture as the line format [`FrameHost::parse`] reads.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "frames {}", self.frames);
        let _ = writeln!(out, "huffman {}", u8::from(self.huffman));
        let _ = writeln!(out, "player_pos {}", u8::from(self.player_pos));
        let a = &self.arena;
        let _ = writeln!(
            out,
            "arena {} {} {} {} {} {} {}",
            a.suicide,
            a.player_kill,
            a.player_kill_percent,
            a.monster_kill,
            a.player_death,
            a.player_death_percent,
            a.monster_death
        );
        for fixture in &self.clients {
            let c = &fixture.client;
            let _ = writeln!(out, "client");
            let _ = writeln!(out, "client_no {}", c.client_no);
            let _ = writeln!(out, "guid {}", c.guid);
            let _ = writeln!(out, "class {}", c.class);
            let _ = writeln!(out, "name {}", hex(&c.char_name));
            let _ = writeln!(out, "account {}", hex(&c.account));
            let _ = writeln!(out, "level {}", c.level);
            let _ = writeln!(out, "party {}", c.party_id);
            let _ = writeln!(out, "score {}", c.score);
            for pet in &c.pet_list {
                let _ = writeln!(out, "pet {}", hex(pet));
            }
            for (stat, value) in &c.changed_stats {
                let _ = writeln!(out, "stat {stat} {value}");
            }
            for corpse in &c.corpses {
                let _ = writeln!(out, "corpse {corpse}");
            }
            let _ = writeln!(out, "refresh_inventory {}", u8::from(c.refresh_inventory));
            let _ = writeln!(out, "near_rooms_active {}", u8::from(c.near_rooms_active));
            let _ = writeln!(out, "join_frame {}", fixture.join_frame);
            let mut rooms = format!("room {}", fixture.room);
            for room in &fixture.adjacent_rooms {
                let _ = write!(rooms, " {room}");
            }
            let _ = writeln!(out, "{rooms}");
            if let Some(unit) = &c.unit {
                let _ = writeln!(out, "unit {}", vitals_text(unit));
            }
            if let Some(prime) = &fixture.prime {
                let _ = writeln!(out, "prime {}", vitals_text(prime));
            }
            let _ = writeln!(out, "end");
        }
        for (frame, event) in &self.events {
            let _ = match event {
                HostEvent::Overhead { client } => writeln!(out, "overhead {frame} {client}"),
                HostEvent::Kill { killer, victim } => writeln!(
                    out,
                    "kill {frame} {} {}",
                    combatant_text(*killer),
                    combatant_text(*victim)
                ),
                HostEvent::Dead { client, dead } => {
                    writeln!(out, "dead {frame} {client} {}", u8::from(*dead))
                }
                HostEvent::Relation {
                    client,
                    other,
                    flags,
                } => writeln!(out, "relation {frame} {client} {other} {flags}"),
            };
        }
        out
    }

    /// Parse the line format of [`FrameHost::to_text`].
    pub fn parse(text: &str) -> io::Result<Self> {
        let mut host = FrameHost::default();
        let mut current: Option<HostClient> = None;
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let mut fields = line.split_whitespace();
            let key = fields.next().unwrap_or_default();
            if let Some(fixture) = current.as_mut() {
                let c = &mut fixture.client;
                match key {
                    "client_no" => c.client_no = number(fields.next(), key)?,
                    "guid" => c.guid = number(fields.next(), key)?,
                    "class" => c.class = number(fields.next(), key)?,
                    "name" => c.char_name = unhex(fields.next().unwrap_or("-"))?,
                    "account" => c.account = unhex(fields.next().unwrap_or("-"))?,
                    "level" => c.level = number(fields.next(), key)?,
                    "party" => c.party_id = number(fields.next(), key)?,
                    "score" => c.score = number(fields.next(), key)?,
                    "pet" => c.pet_list.push(unhex(fields.next().unwrap_or("-"))?),
                    "stat" => c
                        .changed_stats
                        .push((number(fields.next(), "stat")?, number(fields.next(), "value")?)),
                    "corpse" => c.corpses.push(number(fields.next(), key)?),
                    "refresh_inventory" => c.refresh_inventory = number::<u8>(fields.next(), key)? != 0,
                    "near_rooms_active" => c.near_rooms_active = number::<u8>(fields.next(), key)? != 0,
                    "join_frame" => fixture.join_frame = number(fields.next(), key)?,
                    "room" => {
                        fixture.room = number(fields.next(), key)?;
                        fixture.adjacent_rooms = fields
                            .map(|room| number(Some(room), "adjacent room"))
                            .collect::<io::Result<_>>()?;
                    }
                    "unit" => c.unit = Some(parse_vitals(fields)?),
                    "prime" => fixture.prime = Some(parse_vitals(fields)?),
                    "end" => host.clients.push(current.take().unwrap()),
                    _ => return Err(invalid(format!("unknown client field {key:?}"))),
                }
                continue;
            }
            match key {
                "frames" => host.frames = number(fields.next(), key)?,
                "huffman" => host.huffman = number::<u8>(fields.next(), key)? != 0,
                "player_pos" => host.player_pos = number::<u8>(fields.next(), key)? != 0,
                "arena" => {
                    host.arena = ArenaTxt {
                        suicide: number(fields.next(), "suicide")?,
                        player_kill: number(fields.next(), "player_kill")?,
                        player_kill_percent: number(fields.next(), "player_kill_percent")?,
                        monster_kill: number(fields.next(), "monster_kill")?,
                        player_death: number(fields.next(), "player_death")?,
                        player_death_percent: number(fields.next(), "player_death_percent")?,
                        monster_death: number(fields.next(), "monster_death")?,
                    }
                }
                "client" => current = Some(HostClient::default()),
                "overhead" => {
                    let frame = number(fields.next(), "frame")?;
                    let client = number(fields.next(), "client")?;
                    host.events.push((frame, HostEvent::Overhead { client }));
                }
                "kill" => {
                    let frame = number(fields.next(), "frame")?;
                    let killer = combatant(fields.next().unwrap_or_default())?;
                    let victim = combatant(fields.next().unwrap_or_default())?;
                    host.events.push((frame, HostEvent::Kill { killer, victim }));
                }
                "dead" => {
                    let frame = number(fields.next(), "frame")?;
                    let client = number(fields.next(), "client")?;
                    let dead = number::<u8>(fields.next(), "dead")? != 0;
                    host.events.push((frame, HostEvent::Dead { client, dead }));
                }
                "relation" => {
                    let frame = number(fields.next(), "frame")?;
                    let client = number(fields.next(), "client")?;
                    let other = number(fields.next(), "other")?;
                    let flags = number(fields.next(), "flags")?;
                    host.events.push((
                        frame,
                        HostEvent::Relation {
                            client,
                            other,
                            flags,
                        },
                    ));
                }
                _ => return Err(invalid(format!("unknown fixture line {line:?}"))),
            }
        }
        if current.is_some() {
            return Err(invalid("client block without end"));
        }
        Ok(host)
    }
}

impl FrameReport {
    /// One `key values...` line per field.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "frames {}", self.frames);
        for (client, outcome) in &self.flushes {
            let _ = writeln!(
                out,
                "flush {client} {} {} {}",
                outcome.sent,
                u8::from(outcome.status_updates),
                u8::from(outcome.disconnect)
            );
        }
        for (client, frame) in &self.vitals_evaluations {
            let _ = writeln!(out, "evaluation {client} {frame}");
        }
        for (client, score) in self.scores.iter().enumerate() {
            let _ = writeln!(out, "score {client} {score}");
        }
        for (client, hp) in self.final_hitpoints.iter().enumerate() {
            let _ = writeln!(out, "hitpoints {client} {hp}");
        }
        out
    }

    /// Parse [`FrameReport::to_text`] output (other lines are ignored).
    pub fn parse(text: &str) -> io::Result<Self> {
        let mut report = FrameReport::default();
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            match fields.next() {
                Some("frames") => report.frames = number(fields.next(), "frames")?,
                Some("flush") => {
                    let client = number(fields.next(), "client")?;
                    let sent = number(fields.next(), "sent")?;
                    let status_updates = number::<u8>(fields.next(), "status")? != 0;
                    let disconnect = number::<u8>(fields.next(), "disconnect")? != 0;
                    report.flushes.push((
                        client,
                        FlushOutcome {
                            sent,
                            status_updates,
                            disconnect,
                            ..FlushOutcome::default()
                        },
                    ));
                }
                Some("evaluation") => report
                    .vitals_evaluations
                    .push((number(fields.next(), "client")?, number(fields.next(), "frame")?)),
                Some("score") => {
                    let _client: usize = number(fields.next(), "client")?;
                    report.scores.push(number(fields.next(), "score")?);
                }
                Some("hitpoints") => {
                    let _client: usize = number(fields.next(), "client")?;
                    report.final_hitpoints.push(number(fields.next(), "hitpoints")?);
                }
                _ => {}
            }
        }
        Ok(report)
    }
}
