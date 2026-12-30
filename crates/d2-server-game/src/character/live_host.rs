//! `serve-character --live-world` hosts two saved characters in one `monster::live::Area`.
//! Movement, combat and room changes use the same `LiveWorld` hooks as a realm game. Each
//! checkpoint or departure rewrites the character's save in place.

use std::{
    collections::BTreeMap,
    io,
    num::NonZeroU32,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use crate::{
    data_source::{DataRoot, DataSource},
    multi_peer::{AdmitError, AuthorizedPeer, LiveDeparture, MultiPeerApplication, PERIODIC_SAVE_FRAMES, Peer, PeerInput, PeerReply, QueueLoad},
    session::{Application, ApplicationLoad},
};
use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::{
    CharacterAdmission, CharacterSnapshot, PRIMARY_CHARACTER, SECONDARY_CHARACTER,
    live_world::{LiveData, LiveWorld},
};

pub(crate) struct LiveCharacters {
    data_root: DataRoot,
    forced_seed: u32,
    /// Includes ticks while the game is empty or waiting for JoinAct.
    game_frame: u32,
    seats: [CharacterAdmission; 2],
    /// Allocate player IDs from the same sequence as the area.
    next_unit_id: Arc<AtomicU32>,
    /// The world's installed data, read before the host listens.
    data: LiveData,
    world: Option<LiveWorld>,
}

impl LiveCharacters {
    fn enter(
        &mut self,
        peer: Peer,
        client: crate::egress::frame::Client,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
        queue_load: QueueLoad<'_>,
    ) -> Result<(), AdmitError> {
        let seat = self.seat(peer)?;
        let loaded = seat
            .slot
            .player
            .as_ref()
            .ok_or_else(|| io::Error::other("live world admitted an unloaded character"))?;
        let player = seat.live_player(loaded.unit_id).map_err(AdmitError::Rejected)?;
        if self.world.is_none() {
            let mut world = LiveWorld::create_from(Some(self.data.clone()), &self.data_root, &player, self.forced_seed)?;
            world.set_initial_frame(self.game_frame);
            world.set_player_guid_counter(Arc::clone(&self.next_unit_id));
            self.world = Some(world);
        }
        let world = self.world.as_mut().expect("created above");
        world.admit(peer, client, &player, bootstrap, priming_at, queue_load)
    }

    /// Open both saves for in-place persistence. Use `forced_seed` unless `FORCED_SEED_SENTINEL`
    /// selects the clock.
    pub(crate) fn open(
        data_root: &DataRoot,
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        difficulty: u8,
        forced_seed: u32,
        archives: &mut DataSource,
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        let mut open = |path: &Path| {
            CharacterAdmission::open_with_difficulty(path, game_hash, game_token, difficulty, archives)
        };
        let (primary_ticket, mut primary) = open(paths[0])?;
        let (secondary_ticket, mut secondary) = open(paths[1])?;
        if primary
            .slot
            .save
            .name
            .eq_ignore_ascii_case(&secondary.slot.save.name)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "live characters must have distinct names",
            ));
        }
        if primary.slot.save.is_expansion() != secondary.slot.save.is_expansion() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "live characters must use the same expansion mode",
            ));
        }
        let [first, second] = CharacterSnapshot::open_in_place_pair(paths)?;
        primary.snapshot = Some(first);
        secondary.snapshot = Some(second);
        let authorized = [
            AuthorizedPeer {
                identity: PRIMARY_CHARACTER,
                ticket: primary_ticket,
            },
            AuthorizedPeer {
                identity: SECONDARY_CHARACTER,
                ticket: secondary_ticket,
            },
        ];
        let data = LiveData::load(data_root, primary.slot.save.is_expansion(), difficulty)?;
        let next_unit_id = Arc::new(AtomicU32::new(1));
        // Build collision, monster regions and quest state before accepting connections so
        // frame-zero admission cannot exhaust the socket read timeout under load.
        let mut world = LiveWorld::create_game(
            Some(data.clone()),
            data_root,
            primary.slot.save.is_expansion(),
            difficulty,
            false,
            forced_seed,
        )?;
        world.set_player_guid_counter(Arc::clone(&next_unit_id));
        Ok((
            authorized,
            Self {
                data_root: data_root.clone(),
                forced_seed,
                game_frame: 0,
                seats: [primary, secondary],
                next_unit_id,
                data,
                world: Some(world),
            },
        ))
    }

    fn seat(&self, peer: Peer) -> io::Result<&CharacterAdmission> {
        self.seats.get(seat_index(peer)?).ok_or_else(unknown)
    }

    fn seat_mut(&mut self, peer: Peer) -> io::Result<&mut CharacterAdmission> {
        self.seats.get_mut(seat_index(peer)?).ok_or_else(unknown)
    }

    /// Hand the live world's state of this character to its save writer.
    fn take_live_save(&mut self, peer: Peer) -> io::Result<()> {
        if let Some(world) = self.world.as_mut() {
            let save = world.save_state(peer);
            self.seat_mut(peer)?.set_live_save(save);
        }
        Ok(())
    }
}

fn seat_index(peer: Peer) -> io::Result<usize> {
    match peer.identity {
        PRIMARY_CHARACTER => Ok(0),
        SECONDARY_CHARACTER => Ok(1),
        _ => Err(unknown()),
    }
}

fn unknown() -> io::Error {
    io::Error::other("live world: unknown character")
}

impl MultiPeerApplication for LiveCharacters {
    fn game_frame(&mut self, game_frame: u32) {
        self.game_frame = game_frame;
        if let Some(world) = &mut self.world {
            world.set_initial_frame(game_frame);
        }
    }

    fn dispose_empty_game(&mut self) {
        self.world = None;
        self.next_unit_id = Arc::new(AtomicU32::new(1));
    }

    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.seat(peer)
            .expect("fixed admission authorizes both seats")
            .game_flags()
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        let unit_id = NonZeroU32::new(self.next_unit_id.fetch_add(1, Ordering::Relaxed))
            .ok_or_else(|| io::Error::other("player unit ids are exhausted"))?;
        // A terminal save releases the player. The next connection gets a fresh GUID.
        self.seat_mut(peer)?.load_for_peer(unit_id)
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.seat(peer)
            .is_ok_and(|seat| seat.queue_active_pongs())
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        true
    }

    fn difficulty_scaling_request(&mut self, _peer: Peer, custom: Option<u8>) -> io::Result<()> {
        if let Some(world) = self.world.as_mut() {
            world.set_difficulty_scaling(custom, true);
        }
        Ok(())
    }

    fn mod_message_request(
        &mut self,
        peer: Peer,
        channel_id: u16,
        payload: Vec<u8>,
    ) -> io::Result<()> {
        if let Some(world) = self.world.as_mut() {
            world.handle_mod_message(peer, channel_id, &payload);
        }
        Ok(())
    }

    fn take_mod_messages(&mut self, peer: Peer) -> Vec<Vec<u8>> {
        self.world
            .as_mut()
            .map_or_else(Vec::new, |world| world.take_mod_messages(peer))
    }

    fn take_injected_packets(&mut self, peer: Peer) -> Vec<Vec<u8>> {
        self.world
            .as_mut()
            .map_or_else(Vec::new, |world| world.take_injected_packets(peer))
    }

    fn peer_unit_id(&self, peer: Peer) -> u32 {
        self.world
            .as_ref()
            .map_or(u32::from(peer.identity.0), |world| world.peer_unit_id(peer))
    }

    fn advance(&mut self, _: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        for input in inputs {
            self.seat_mut(input.peer)?.apply_command(&input.message);
            if let Some(world) = self.world.as_mut() {
                world.apply(input.peer, &input.frame);
            }
        }
        Ok(Vec::new())
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.take_live_save(peer)?;
        if let Some(world) = self.world.as_mut() {
            world.forget(peer);
        }
        Application::save(self.seat_mut(peer)?)
    }

    fn egress_client(
        &mut self,
        peer: Peer,
    ) -> Option<(crate::egress::frame::Client, Option<usize>)> {
        let seat = self.seat(peer).ok()?;
        let player = seat
            .live_player(seat.slot.player.as_ref()?.unit_id)
            .inspect_err(|error| eprintln!("live world: character unavailable: {error}"))
            .ok()?;
        Some((player.client, seat.load_priming_at()))
    }

    fn owns_egress_game(&self) -> bool {
        true
    }

    fn join_act_pending(&mut self, peer: Peer) -> io::Result<bool> {
        // Wait for the saved act to finish building in an existing world. If the world is absent,
        // admission creates it.
        let saved_act = self.seat(peer).map_or(0, CharacterAdmission::saved_act);
        let Some(world) = self.world.as_ref() else {
            return Ok(false);
        };
        // Skip act construction for a refused load.
        if !world.act_resident_or_building(saved_act)
            && self.seat(peer).is_ok_and(CharacterAdmission::load_will_be_refused)
        {
            return Ok(false);
        }
        Ok(self
            .world
            .as_mut()
            .is_some_and(|world| !world.join_act_ready(saved_act)))
    }

    fn live_admit(
        &mut self,
        peer: Peer,
        client: crate::egress::frame::Client,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
        queue_load: QueueLoad<'_>,
    ) -> Result<(), AdmitError> {
        let entered = self.enter(peer, client, bootstrap, priming_at, queue_load);
        if let Err(AdmitError::Rejected(_)) = &entered {
            // The fixed seat stays, so its next connection must be able to load.
            self.seat_mut(peer)?.take_player();
        }
        entered
    }

    fn live_remove(&mut self, peer: Peer, departure: LiveDeparture) {
        if let Some(world) = self.world.as_mut() {
            world.depart(peer, departure);
        }
    }

    fn take_quest_leave(&mut self) -> Option<Peer> {
        self.world.as_mut()?.take_quest_leave(None)
    }

    fn take_disconnect_requests(&mut self) -> Vec<(Peer, u8)> {
        self.world
            .as_mut()
            .map(LiveWorld::take_disconnect_requests)
            .unwrap_or_default()
    }

    fn live_queue(&mut self, peer: Peer, messages: &[ServerMessage]) {
        if let Some(world) = self.world.as_mut() {
            world.queue(peer, messages);
        }
    }

    fn live_pong_pending(&self, peer: Peer) -> bool {
        self.world.as_ref().is_some_and(|world| world.pong_pending(peer))
    }

    fn advance_vacant_world(&mut self, frame: u32) -> io::Result<()> {
        if let Some(world) = &mut self.world {
            world.advance_if_vacant(frame)?;
        }
        Ok(())
    }

    fn live_frame(
        &mut self,
        game_frame: u32,
        room_output: BTreeMap<Peer, Vec<ServerMessage>>,
    ) -> io::Result<Vec<Peer>> {
        let Some(world) = self.world.as_mut() else {
            return Ok(Vec::new());
        };
        let entered = world.frame(game_frame, room_output)?;
        // Save after processing player death.
        for peer in world.take_death_saves() {
            self.take_live_save(peer)?;
            Application::save_periodic(self.seat_mut(peer)?)?;
        }
        Ok(entered)
    }

    fn live_flush(
        &mut self,
        peer: Peer,
        send_status_updates: bool,
        send: &mut dyn FnMut(&[u8]) -> usize,
    ) -> crate::egress::flush::FlushOutcome {
        self.world
            .as_mut()
            .map(|world| world.flush_with(peer, send_status_updates, send))
            .unwrap_or_default()
    }

    fn checkpoint_due(&self, _frame: u32) -> bool {
        self.game_frame.is_multiple_of(PERIODIC_SAVE_FRAMES)
    }

    fn save_periodic(&mut self, _frame: u32, peers: &[Peer]) -> io::Result<()> {
        for &peer in peers {
            self.take_live_save(peer)?;
            Application::save_periodic(self.seat_mut(peer)?)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "live_host_load_tests.rs"]
mod load_tests;
