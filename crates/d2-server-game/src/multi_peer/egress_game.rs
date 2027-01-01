//! The multi-peer host's egress game (`serve-character --peer-save --egress-frames`).
//!
//! Each loaded peer supplied by `MultiPeerApplication::egress_client` shares one
//! `egress::frame::Game` with the other peers in its game.
//!
//! 1. Queue replies and Pongs. JoinAct queues the load and inserts the client at the head.
//! 2. Run player timers and movement. Update clients newest first, starting each update with
//! that recipient's room output. Clear unit flags after the last client.
//! 3. Flush with vitals, sending one group per 512-byte node.
//!
//! The application publishes join rows, party information and 0x5A events from its roster. The
//! state transition here sends only 0x04 and the 0x48 refresh.

use std::{collections::BTreeMap, io, sync::mpsc::Sender};

use d2_gs::d2gs_messages::ServerMessage;

use crate::{
    egress::{
        flush::{self, GameType},
        frame::{self, Client, Game, STATE_IN_GAME, STATE_JOINING},
        queue::PacketQueue,
        vitals,
    },
    session::egress_frames::queue_load_into,
};

use super::{AdmitError, ConnectionId, LiveDeparture, MultiPeerApplication, Peer};

pub(super) struct RoomOutput {
    pub messages: Vec<ServerMessage>,
    pub receipt: Option<Sender<()>>,
}

impl RoomOutput {
    fn append(self, client: &mut Client) {
        if self.messages.is_empty() {
            return;
        }
        for message in self.messages {
            client.queue.queue_message(&message);
        }
        if let Some(receipt) = self.receipt {
            client.queue.mark_batch_end(receipt);
        }
    }
}

pub(super) struct EgressGame {
    game: Game,
    /// Connections in dispatch order. Only the local game uses these as client indices.
    members: Vec<ConnectionId>,
    /// The application owns the game's `Game` (a live world,
    /// `MultiPeerApplication::owns_egress_game`): each step goes to its `live_*` hook and
    /// `game` stays empty.
    live: bool,
    /// The live peer and its logon sequence, retained until removal.
    peers: BTreeMap<ConnectionId, (Peer, u64)>,
    /// How a member is leaving, set before its removal; a member without one dropped.
    departures: BTreeMap<ConnectionId, LiveDeparture>,
}

impl EgressGame {
    /// Create a game at the supplied frame number.
    pub(super) fn new(frame: u32) -> Self {
        Self {
            game: Game {
                frame,
                application_membership: true,
                ..Game::default()
            },
            members: Vec::new(),
            live: false,
            peers: BTreeMap::new(),
            departures: BTreeMap::new(),
        }
    }

    /// A game whose `Game` the application owns (see [`EgressGame::live`]).
    pub(super) fn live(frame: u32) -> Self {
        Self {
            live: true,
            ..Self::new(frame)
        }
    }

    fn index(&self, id: ConnectionId) -> Option<usize> {
        self.members.iter().position(|&member| member == id)
    }

    pub(super) fn members(&self) -> &[ConnectionId] {
        &self.members
    }

    /// Queue the JoinAct load, link the client and place its unit. Placement schedules
    /// regeneration for the next frame.
    pub(super) fn admit(
        &mut self,
        application: &mut dyn MultiPeerApplication,
        peer: Peer,
        mut client: Client,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
    ) -> Result<(), AdmitError> {
        let id = peer.connection;
        if self.live {
            let registration = client.registration;
            application.live_admit(peer, client, bootstrap, priming_at, &queue_load_into)?;
            // A delayed JoinAct keeps its original place in the dispatch walk.
            let at = self.members.partition_point(|other| self.peers[other].1 > registration);
            self.members.insert(at, id);
            self.peers.insert(id, (peer, registration));
            return Ok(());
        }
        queue_load_into(&mut client, bootstrap, priming_at).map_err(AdmitError::Rejected)?;
        client.connection_state = STATE_JOINING;
        let room = client.room.take();
        let adjacent = std::mem::take(&mut client.adjacent_rooms);
        frame::insert_client_at_head(&mut self.game, client);
        self.members.insert(0, id);
        if let Some(room) = room {
            frame::place_player(&mut self.game, 0, room, adjacent);
        }
        Ok(())
    }

    /// Record how a member leaves, for its later [`EgressGame::remove`].
    pub(super) fn set_departure(&mut self, id: ConnectionId, departure: LiveDeparture) {
        if self.index(id).is_some() {
            self.departures.insert(id, departure);
        }
    }

    /// The departure of a client that has none set yet.
    pub(super) fn default_departure(&mut self, id: ConnectionId, departure: LiveDeparture) {
        if self.index(id).is_some() {
            self.departures.entry(id).or_insert(departure);
        }
    }

    /// Remove the client and its unit from the game.
    pub(super) fn remove(&mut self, application: &mut dyn MultiPeerApplication, id: ConnectionId) -> bool {
        let departure = self.departures.remove(&id).unwrap_or_default();
        let Some(index) = self.index(id) else {
            return false;
        };
        self.members.remove(index);
        if self.live {
            if let Some((peer, _)) = self.peers.remove(&id) {
                application.live_remove(peer, departure);
            }
            return true;
        }
        frame::remove_client(&mut self.game, index);
        true
    }

    /// Append each message to the client's packet queue.
    pub(super) fn queue(
        &mut self,
        application: &mut dyn MultiPeerApplication,
        id: ConnectionId,
        messages: &[ServerMessage],
    ) {
        if self.live {
            if let Some(&(peer, _)) = self.peers.get(&id) {
                application.live_queue(peer, messages);
            }
            return;
        }
        let Some(index) = self.index(id) else { return };
        for message in messages {
            self.game.clients[index].queue.queue_message(message);
        }
    }

    pub(super) fn pong_pending(&self, application: &dyn MultiPeerApplication, id: ConnectionId) -> bool {
        if self.live {
            return self.peers.get(&id).is_some_and(|&(peer, _)| application.live_pong_pending(peer));
        }
        self.index(id).is_some_and(|i| self.game.clients[i].queue.pong_pending())
    }

    /// Gold after an application change.
    pub(super) fn set_gold(&mut self, id: ConnectionId, gold: u32) {
        if self.live {
            return;
        }
        let Some(index) = self.index(id) else { return };
        if let Some(unit) = &mut self.game.clients[index].unit {
            unit.gold = gold;
        }
    }

    /// Path position and SP1 target after movement, used by the next vitals update.
    pub(super) fn set_position(
        &mut self,
        id: ConnectionId,
        position: (u32, u32),
        target: (u32, u32),
    ) {
        if self.live {
            return;
        }
        let Some(index) = self.index(id) else { return };
        if let Some(unit) = &mut self.game.clients[index].unit {
            unit.position = position;
            unit.path_sp1 = Some(target);
        }
    }

    /// Advance the frame and run player timers before movement.
    pub(super) fn begin_frame(&mut self, game_frame: u32) {
        self.game.frame = game_frame;
        if self.live {
            // The live world runs its entire frame in `finish_frame`.
            return;
        }
        frame::dispatch_player_timers(&mut self.game);
    }

    /// Start each client update with its `room_output`, then clear unit flags after all
    /// clients. Return the connections that entered state 4 and queued 0x04.
    pub(super) fn finish_frame(
        &mut self,
        application: &mut dyn MultiPeerApplication,
        near_rooms_active: &dyn Fn(&dyn MultiPeerApplication, ConnectionId) -> bool,
        mut room_output: BTreeMap<ConnectionId, RoomOutput>,
    ) -> io::Result<Vec<ConnectionId>> {
        if self.live {
            let output = room_output
                .into_iter()
                // Application-owned worlds manage their own queues and do not request receipts.
                .filter_map(|(id, batch)| self.peers.get(&id).map(|&(peer, _)| (peer, batch.messages)))
                .collect();
            let entered = application.live_frame(self.game.frame, output)?;
            return Ok(entered.into_iter().map(|peer| peer.connection).collect());
        }
        for (index, &id) in self.members.iter().enumerate() {
            self.game.clients[index].near_rooms_active = near_rooms_active(application, id);
        }
        let before: Vec<u32> = self
            .game
            .clients
            .iter()
            .map(|client| client.connection_state)
            .collect();
        let members = self.members.clone();
        frame::update_clients_with_enter(
            &mut self.game,
            &mut |game, index| {
                if let Some(batch) = room_output.remove(&members[index]) {
                    batch.append(&mut game.clients[index]);
                }
                Ok(())
            },
            &mut |_, _| Ok(()),
            &mut |game, index| {
                for (to, message) in application.egress_entered_membership(members[index]) {
                    if let Some(recipient) = members.iter().position(|&member| member == to) {
                        game.clients[recipient].queue.queue_message(&message);
                    }
                }
                Ok(())
            },
        )
        .map_err(io::Error::from)?;
        // Output for a client without a control unit still goes out with its next flush.
        for (id, batch) in room_output {
            if let Some(index) = self.index(id) {
                batch.append(&mut self.game.clients[index]);
            }
        }
        frame::process_unit_update_flags(&mut self.game);
        Ok(self
            .game
            .clients
            .iter()
            .zip(before)
            .zip(&self.members)
            .filter(|((client, before), _)| {
                *before != STATE_IN_GAME && client.connection_state == STATE_IN_GAME
            })
            .map(|(_, &id)| id)
            .collect())
    }

    /// Flush queued nodes in order. A zero return from `send` indicates failure.
    pub(super) fn flush_with(
        &mut self,
        application: &mut dyn MultiPeerApplication,
        id: ConnectionId,
        send_status_updates: bool,
        send: &mut dyn FnMut(&[u8]) -> usize,
    ) -> (flush::FlushOutcome, Vec<Sender<()>>) {
        if self.live {
            let outcome = self
                .peers
                .get(&id)
                .map(|&(peer, _)| application.live_flush(peer, send_status_updates, send))
                .unwrap_or_default();
            return (outcome, Vec::new());
        }
        let Some(index) = self.index(id) else {
            return Default::default();
        };
        let frame_no = self.game.frame as i32;
        let client = &mut self.game.clients[index];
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
        flush::flush_client_with_receipts(
            queue,
            GameType::Closed,
            send_status_updates,
            state,
            &mut status,
            send,
            None,
        )
    }

    /// [`Self::flush_with`] where every send succeeds: the queued nodes in send order.
    pub(super) fn flush(
        &mut self,
        application: &mut dyn MultiPeerApplication,
        id: ConnectionId,
        send_status_updates: bool,
    ) -> (Vec<Vec<u8>>, Vec<Sender<()>>) {
        let mut nodes = Vec::new();
        let (_, receipts) = self.flush_with(application, id, send_status_updates, &mut |bytes| {
            nodes.push(bytes.to_vec());
            bytes.len().max(1)
        });
        (nodes, receipts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(guid: u32) -> Client {
        Client {
            guid,
            unit: Some(vitals::PlayerVitals::default()),
            room: Some(0),
            adjacent_rooms: vec![0],
            ..Client::default()
        }
    }

    struct Fixed;

    impl MultiPeerApplication for Fixed {
        fn game_flags(&self, _: Peer) -> d2_gs::d2gs_messages::s2c::GameFlags {
            unreachable!()
        }
        fn load(&mut self, _: Peer) -> io::Result<crate::session::ApplicationLoad> {
            unreachable!()
        }
        fn advance(&mut self, _: u32, _: &[super::super::PeerInput]) -> io::Result<Vec<super::super::PeerReply>> {
            unreachable!()
        }
        fn save(&mut self, _: Peer) -> io::Result<()> {
            unreachable!()
        }
    }

    fn peer(id: u64) -> Peer {
        Peer { identity: super::super::PeerIdentity(id as u16), connection: ConnectionId(id) }
    }

    #[test]
    fn open_flush_reaches_only_batches_ending_in_the_dispatched_nodes() {
        use std::sync::mpsc::{self, TryRecvError};
        use crate::egress::queue::NODE_BYTES;

        let mut client = client(1);
        for tag in [1, 2] {
            client.queue_packet(&[tag; NODE_BYTES]);
        }
        let append = |client: &mut Client, count| {
            let (sender, receiver) = mpsc::channel();
            RoomOutput {
                messages: vec![crate::session::pong(); count],
                receipt: Some(sender),
            }
            .append(client);
            receiver
        };
        let first = append(&mut client, 1);
        // This batch begins in node three and ends in node four.
        let across = append(&mut client, 16);
        let same_end = append(&mut client, 1);
        assert_eq!(client.queue.chain().len(), 4);
        let dispatch = |queue: &mut PacketQueue, accepted: bool| {
            flush::flush_client_with_receipts(
                queue,
                GameType::OpenHost,
                false,
                STATE_IN_GAME,
                &mut |_| {},
                &mut |bytes| if accepted { bytes.len() } else { 0 },
                None,
            )
        };
        let (sent, reached) = dispatch(&mut client.queue, true);
        assert_eq!((sent.sent, reached.len()), (3, 1));
        assert_eq!(first.try_recv(), Err(TryRecvError::Empty));
        drop(reached);
        assert_eq!(first.try_recv(), Err(TryRecvError::Disconnected));
        assert!(dispatch(&mut client.queue, false).1.is_empty());
        assert_eq!(across.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(same_end.try_recv(), Err(TryRecvError::Empty));
        let (sent, reached) = dispatch(&mut client.queue, true);
        assert_eq!((sent.sent, reached.len()), (1, 2));
        reached[0].send(()).unwrap();
        assert_eq!(across.try_recv(), Ok(()));
        assert_eq!(same_end.try_recv(), Err(TryRecvError::Empty));
        reached[1].send(()).unwrap();
        assert_eq!(same_end.try_recv(), Ok(()));
    }

    #[test]
    fn newest_client_heads_the_list_and_both_reach_state_four_with_their_own_04() {
        let app = &mut Fixed;
        let mut egress = EgressGame::new(0);
        let pong = crate::session::pong();
        egress.admit(app, peer(1), client(1), &[], None).unwrap();
        egress.begin_frame(1);
        let entered = egress.finish_frame(app, &|_, _| true, BTreeMap::new()).unwrap();
        assert_eq!(entered, [ConnectionId(1)]);
        egress.flush(app, ConnectionId(1), true);

        egress.admit(app, peer(2), client(2), &[], None).unwrap();
        assert_eq!(egress.members(), [ConnectionId(2), ConnectionId(1)]);
        egress.begin_frame(2);
        let output = BTreeMap::from([(ConnectionId(1), RoomOutput {
            messages: vec![pong.clone()],
            receipt: None,
        })]);
        let entered = egress.finish_frame(app, &|_, _| true, output).unwrap();
        assert_eq!(entered, [ConnectionId(2)]);
        let incumbent: Vec<u8> = egress.flush(app, ConnectionId(1), false).0.concat();
        assert_eq!(&incumbent[..pong.encode().len()], pong.encode().as_slice());

        assert!(egress.remove(app, ConnectionId(2)));
        assert_eq!(egress.members(), [ConnectionId(1)]);
    }

    /// Publish to the existing client during the entrant's update.
    struct Announcing(Vec<ConnectionId>);

    impl MultiPeerApplication for Announcing {
        fn game_flags(&self, _: Peer) -> d2_gs::d2gs_messages::s2c::GameFlags {
            unreachable!()
        }
        fn load(&mut self, _: Peer) -> io::Result<crate::session::ApplicationLoad> {
            unreachable!()
        }
        fn advance(&mut self, _: u32, _: &[super::super::PeerInput]) -> io::Result<Vec<super::super::PeerReply>> {
            unreachable!()
        }
        fn save(&mut self, _: Peer) -> io::Result<()> {
            unreachable!()
        }
        fn egress_entered_membership(&mut self, entrant: ConnectionId) -> Vec<(ConnectionId, ServerMessage)> {
            self.0.push(entrant);
            if entrant == ConnectionId(2) {
                vec![(ConnectionId(1), ServerMessage::LoadComplete(d2_gs::d2gs_messages::s2c::LoadComplete {}))]
            } else {
                Vec::new()
            }
        }
    }

    /// The entrant updates first, so the existing client receives membership before its own
    /// room output in the same flush.
    #[test]
    fn entrant_membership_reaches_the_incumbent_before_its_room_output_in_the_same_frame() {
        let app = &mut Announcing(Vec::new());
        let mut egress = EgressGame::new(0);
        let pong = crate::session::pong();
        egress.admit(app, peer(1), client(1), &[], None).unwrap();
        egress.begin_frame(1);
        egress.finish_frame(app, &|_, _| true, BTreeMap::new()).unwrap();
        egress.flush(app, ConnectionId(1), true);

        egress.admit(app, peer(2), client(2), &[], None).unwrap();
        egress.begin_frame(2);
        let output = BTreeMap::from([(ConnectionId(1), RoomOutput {
            messages: vec![pong.clone()],
            receipt: None,
        })]);
        let entered = egress.finish_frame(app, &|_, _| true, output).unwrap();
        assert_eq!(entered, [ConnectionId(2)]);
        assert_eq!(app.0, [ConnectionId(1), ConnectionId(2)]);
        let membership = ServerMessage::LoadComplete(d2_gs::d2gs_messages::s2c::LoadComplete {}).encode();
        let mut expected = membership.clone();
        expected.extend_from_slice(&pong.encode());
        let incumbent: Vec<u8> = egress.flush(app, ConnectionId(1), false).0.concat();
        assert_eq!(&incumbent[..expected.len()], expected.as_slice());
    }


    /// A ping's pong is queued in the client's packet queue like any other reply. Alone there it
    /// is a dispatch head, so the flush's status update forces the stamina and position report
    /// from room ticker 10, after the pong. A client with an empty queue waits for ticker 20.
    #[test]
    fn a_queued_pong_alone_forces_the_status_report_from_room_ticker_ten() {
        let app = &mut Fixed;
        let mut egress = EgressGame::new(0);
        let unit = vitals::PlayerVitals {
            hitpoints: 100 << 8,
            max_life: 100 << 8,
            stamina: 50 << 8,
            position: (5000, 5000),
            ..vitals::PlayerVitals::default()
        };
        for id in [1, 2] {
            let client = Client { unit: Some(unit), ..client(id as u32) };
            egress.admit(app, peer(id), client, &[], None).unwrap();
        }
        egress.begin_frame(1);
        egress.finish_frame(app, &|_, _| true, BTreeMap::new()).unwrap();
        for id in [1, 2] {
            egress.flush(app, ConnectionId(id), true);
        }
        fn member(egress: &mut EgressGame, id: u64) -> &mut Client {
            let index = egress.index(ConnectionId(id)).expect("member");
            &mut egress.game.clients[index]
        }
        for id in [1, 2] {
            let client = member(&mut egress, id);
            client.room_ticker = 10;
            client.unit.as_mut().expect("control unit").stamina = 40 << 8;
        }
        let pong = crate::session::pong();
        egress.queue(app, ConnectionId(1), std::slice::from_ref(&pong));

        let pinged: Vec<u8> = egress.flush(app, ConnectionId(1), true).0.concat();
        let pong = pong.encode();
        assert_eq!(&pinged[..pong.len()], pong.as_slice());
        assert!(pinged.len() > pong.len(), "a status report follows the pong: {pinged:02x?}");
        assert_eq!(member(&mut egress, 1).room_ticker, 0);

        assert!(egress.flush(app, ConnectionId(2), true).0.is_empty());
        assert_eq!(member(&mut egress, 2).room_ticker, 10);
    }
}
