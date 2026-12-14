//! Session output for a character with an `Application::egress_client`.
//!
//! 1. Queue replies and Pongs in 512-byte nodes. JoinAct adds the bootstrap to the same chain
//! as the first join sequence.
//! 2. Advance the frame and run player timers before owner output. Client updates handle
//! changed stats, bit-21 inventory refreshes and entry into state 4. Entry sends 0x04, 0x48,
//! join and party packets and the 0x5A event. The 0x04 replaces scripted LoadComplete.
//! 3. Clear unit flags each frame. Every twentieth frame, run quest timers after cleanup.
//! 4. Add vitals and flush each node as a mode-1 send. Catalogue replies and unqueued Pongs
//! bypass this queue.

use std::{io, net::TcpStream, time::Instant};

use d2_gs::d2gs_messages::ServerMessage;

use crate::{
    egress::{
        flush::{self, FlushOutcome, GameType},
        frame::{self, Client, Game, QUEST_TIMER_FRAMES, STATE_IN_GAME, STATE_JOINING},
        queue::PacketQueue,
        quests::{self, QuestControl, QuestFixture},
        vitals, writers,
    },
    save_transfer::SaveTransfer,
    transport::{Connection, SOCKET_WRITE_TIMEOUT},
};

pub(crate) struct EgressFrames {
    /// The seed until the first frame places the unit.
    seed: Option<Client>,
    /// The load priming was queued with the load bootstrap.
    primed: bool,
    /// The application's quest state, installed at placement.
    quests: Option<QuestFixture>,
    /// The fixture's Diablo kill age, converted to a kill stamp by the first `finish_frame`.
    diablo_kill_elapsed_ms: Option<u32>,
    pub(crate) game: Game,
}

impl EgressFrames {
    pub(crate) fn new(client: Client) -> Self {
        Self {
            seed: Some(client),
            primed: false,
            quests: None,
            diablo_kill_elapsed_ms: None,
            game: Game::default(),
        }
    }

    pub(crate) fn with_quests(mut self, quests: Option<QuestFixture>) -> Self {
        self.quests = quests;
        self
    }

    /// The JoinAct handler's load sends, queued (see [`queue_load_into`]).
    pub(crate) fn queue_load(
        &mut self,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
    ) -> io::Result<()> {
        let Some(client) = self.seed.as_mut() else {
            return Ok(());
        };
        queue_load_into(client, bootstrap, priming_at)?;
        self.primed = true;
        Ok(())
    }

    /// Place the unit before the first frame, schedule regeneration for the next frame and
    /// enter connection state 3.
    fn place(&mut self, frame: u32) {
        let Some(mut client) = self.seed.take() else {
            return;
        };
        if !self.primed {
            prime(&mut client);
        }
        client.connection_state = STATE_JOINING;
        let room = client.room.take();
        let adjacent = std::mem::take(&mut client.adjacent_rooms);
        self.game.frame = frame.wrapping_sub(1);
        self.game.clients = vec![client];
        // Account for one quest tick per earlier multiple of 20.
        self.game.quests.tick = QuestControl::tick_before_frame(frame);
        if let Some(fixture) = self.quests.take() {
            let tick = self.game.quests.tick;
            self.game.quests = QuestControl {
                tick,
                ..fixture.control
            };
            for (callback, timeout) in fixture.armed {
                self.game.quests.add_timer(callback, timeout);
            }
            self.diablo_kill_elapsed_ms = fixture.diablo_kill_elapsed_ms;
        }
        if let Some(room) = room {
            frame::place_player(&mut self.game, 0, room, adjacent);
        }
    }

    /// The player reached connection state 4 (its 0x04 was queued on an earlier frame).
    pub(crate) fn in_game(&self) -> bool {
        self.game
            .clients
            .first()
            .is_some_and(|client| client.connection_state == STATE_IN_GAME)
    }

    pub(crate) fn queue<'a>(&mut self, frame: u32, messages: impl IntoIterator<Item = &'a ServerMessage>) {
        self.place(frame);
        for message in messages {
            self.game.clients[0].queue_packet(&message.encode());
        }
    }

    /// Advance the frame and run player timers before owner output.
    pub(crate) fn begin_frame(&mut self, frame: u32) {
        self.place(frame);
        self.game.frame = frame;
        frame::dispatch_player_timers(&mut self.game);
    }

    /// Update clients using the current near-room readiness, then clear unit flags. Every
    /// twentieth frame run quest timers with the supplied millisecond tick.
    pub(crate) fn finish_frame(&mut self, near_rooms_active: bool, now_ms: u32) -> io::Result<()> {
        self.game.clients[0].near_rooms_active = near_rooms_active;
        frame::update_clients(&mut self.game).map_err(io::Error::from)?;
        frame::process_unit_update_flags(&mut self.game);
        if let Some(elapsed) = self.diablo_kill_elapsed_ms.take()
            && let Some(state) = self.game.quests.terrors_end.as_mut()
        {
            state.kill_tick = now_ms.wrapping_sub(elapsed);
        }
        if self.game.frame % QUEST_TIMER_FRAMES == 0 {
            quests::process_quest_timers(&mut self.game, now_ms).map_err(io::Error::from)?;
        }
        Ok(())
    }

    /// Consume a pending quest request to send the save file.
    pub(crate) fn take_save_file_request(&mut self) -> bool {
        std::mem::take(&mut self.game.quests.save_file_requested)
    }

    /// Flush each queued node as one mode-1 send.
    pub(crate) fn flush(
        &mut self,
        connection: &mut Connection<TcpStream>,
        send_status_updates: bool,
        transfer: Option<&mut SaveTransfer>,
    ) -> io::Result<FlushOutcome> {
        let Some(client) = self.game.clients.first_mut() else {
            return Ok(FlushOutcome::default());
        };
        let frame_no = self.game.frame as i32;
        let state = client.connection_state;
        let Client {
            queue,
            room_ticker,
            basics,
            unit,
            ..
        } = client;
        let mut status = |queue: &mut PacketQueue| {
            vitals::send_player_vital_stats(room_ticker, basics, unit.as_ref(), frame_no, queue);
        };
        let mut failure = None;
        let mut send = |bytes: &[u8]| {
            if failure.is_some() {
                return 0;
            }
            match connection
                .try_send_queued_group(bytes.to_vec(), Instant::now() + SOCKET_WRITE_TIMEOUT)
            {
                Ok(true) => bytes.len().max(1),
                // No bytes were accepted. Count a failed send.
                Ok(false) => 0,
                Err(error) => {
                    failure = Some(error);
                    0
                }
            }
        };
        let outcome = flush::flush_client_with_save(
            queue,
            GameType::Closed,
            send_status_updates,
            state,
            &mut status,
            &mut send,
            transfer,
        );
        match failure {
            // A write error after part of a frame is final for this socket.
            Some(error) => Err(error),
            // The third consecutive failure disconnects the client with reason 0.
            None if outcome.disconnect => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "three consecutive failed sends",
            )),
            None => Ok(outcome),
        }
    }
}

/// Force an initial vitals update before placement so the cached position and velocity start at
/// zero.
pub(crate) fn prime(client: &mut Client) {
    let Client {
        basics,
        unit,
        queue,
        ..
    } = client;
    if let Some(unit) = unit.as_ref() {
        let unplaced = vitals::PlayerVitals {
            position: (0, 0),
            ..*unit
        };
        vitals::life_mana_stamina_location_update(Some(basics), &unplaced, 0, true, queue);
    }
}

/// Queue initial vitals at `priming_at` in the JoinAct bootstrap, normally after the 0x23
/// player data replay and before act and room packets. With `None`, append vitals after the
/// bootstrap.
///
/// Queue changed attributes after the 0x5F portal flags before items and again after the 0x23
/// replay. Both passes leave the flags set, so the first client update sends the same
/// attributes a third time in that flush.
pub fn queue_load_into(
    client: &mut Client,
    bootstrap: &[ServerMessage],
    priming_at: Option<usize>,
) -> io::Result<()> {
    let at = priming_at.unwrap_or(bootstrap.len()).min(bootstrap.len());
    let (character, act) = bootstrap.split_at(at);
    let portal_flags = character
        .iter()
        .position(|message| matches!(message, ServerMessage::PortalFlags(_)));
    for (index, message) in character.iter().enumerate() {
        client.queue_packet(&message.encode());
        if Some(index) == portal_flags {
            queue_changed_stats(client)?;
        }
    }
    queue_changed_stats(client)?;
    prime(client);
    for message in act {
        client.queue_packet(&message.encode());
    }
    Ok(())
}

/// Queue changed attributes without clearing their flags.
fn queue_changed_stats(client: &mut Client) -> io::Result<()> {
    for &(stat, value) in &client.changed_stats.clone() {
        let packet = writers::set_attribute(stat, value).map_err(io::Error::from)?;
        client.queue_packet(&packet);
    }
    Ok(())
}
