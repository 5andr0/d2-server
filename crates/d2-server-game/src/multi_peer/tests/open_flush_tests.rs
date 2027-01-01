//! Enter state four on the first frame with the load-complete node still pending.

use super::*;
use crate::egress::{
    flush::{self, GameType},
    frame::{self, Client, Game, STATE_JOINING},
    queue::NODE_BYTES,
};

struct Joining {
    peer: Peer,
    game: Game,
}

impl MultiPeerApplication for Joining {
    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        unreachable!()
    }

    fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
        unreachable!()
    }

    fn save(&mut self, _: Peer) -> io::Result<()> {
        unreachable!()
    }

    fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        Ok(Vec::new())
    }

    fn live_admit(
        &mut self,
        _: Peer,
        mut client: Client,
        _: &[ServerMessage],
        _: Option<usize>,
        _: &dyn Fn(&mut Client, &[ServerMessage], Option<usize>) -> io::Result<()>,
    ) -> Result<(), AdmitError> {
        client.connection_state = STATE_JOINING;
        client.near_rooms_active = true;
        client.unit = Some(Default::default());
        self.game.clients.push(client);
        Ok(())
    }

    fn live_frame(&mut self, _: u32, _: BTreeMap<Peer, Vec<ServerMessage>>) -> io::Result<Vec<Peer>> {
        assert_eq!(self.game.clients[0].connection_state, STATE_JOINING);
        frame::update_clients(&mut self.game)?;
        assert_eq!(self.game.clients[0].connection_state, frame::STATE_IN_GAME);
        Ok(vec![self.peer])
    }

    fn live_flush(
        &mut self,
        _: Peer,
        status: bool,
        send: &mut dyn FnMut(&[u8]) -> usize,
    ) -> flush::FlushOutcome {
        let client = &mut self.game.clients[0];
        flush::flush_client(
            &mut client.queue,
            GameType::OpenHost,
            status,
            client.connection_state,
            &mut |_| {},
            send,
        )
    }
}

#[test]
fn delayed_join_act_keeps_registration_order_for_updates_and_dispatch() {
    use crate::egress::writers::{self, EventMessage};

    let peer = |id| Peer { identity: PeerIdentity(id), connection: ConnectionId(u64::from(id)) };
    let mut app = Joining {
        peer: peer(1),
        game: Game { appended_clients: true, ..Game::default() },
    };
    let mut game = egress_game::EgressGame::live(0);
    // Both players finish loading on this frame. The first socket registered
    // last and completed JoinAct first.
    for (id, registration, name) in [(1, 2, b"New"), (2, 1, b"Old")] {
        let client = Client {
            registration,
            guid: u32::from(id),
            char_name: name.to_vec(),
            ..Client::default()
        };
        game.admit(&mut app, peer(id), client, &[], None).unwrap();
    }
    assert_eq!(game.members(), &[ConnectionId(1), ConnectionId(2)]);
    frame::update_clients(&mut app.game).unwrap();
    let new = app.game.clients[0].queue.chain().concat();
    let old = app.game.clients[1].queue.chain().concat();
    // Only the first player to enter state four sees both join events.
    let event = writers::system_message(&EventMessage::player_joined(b"New", b"")).unwrap();
    assert!(new.windows(event.len()).any(|packet| packet == event));
    assert!(!old.windows(event.len()).any(|packet| packet == event));
    let scores = [writers::score_update(1, 0), writers::score_update(2, 0)].concat();
    assert!(old.windows(scores.len()).any(|packet| packet == scores));

    // The next entrant sees both incumbents in the same order, then its own row.
    let third = Client { registration: 3, guid: 3, char_name: b"Last".to_vec(), ..Client::default() };
    game.admit(&mut app, peer(3), third, &[], None).unwrap();
    frame::update_clients(&mut app.game).unwrap();
    let row = |guid, name: &[u8]| writers::player_join(&writers::PlayerJoin { guid, name, ..Default::default() });
    let roster = [row(1, b"New"), row(2, b"Old"), row(3, b"Last")].concat();
    let last = app.game.clients[2].queue.chain().concat();
    assert!(last.windows(roster.len()).any(|packet| packet == roster));
}

#[test]
fn input_between_open_flushes_is_unstamped_until_load_complete_is_written() {
    let stop = StopHandle::default();
    let catalogue = Catalogue::default();
    let clock = || 40;
    thread::scope(|scope| {
        let (mut session, mut socket) = active_peer(scope, 1, &stop, &clock, &catalogue);
        let peer = session.peer;
        let mut app = Joining {
            peer,
            game: Game {
                application_membership: true,
                ..Game::default()
            },
        };
        let mut game = egress_game::EgressGame::live(0);
        let mut client = Client::default();
        for tag in 1..=3 {
            client.queue_packet(&[tag; NODE_BYTES]);
        }
        game.admit(&mut app, peer, client, &[], None).unwrap();
        session.egress = Some(SessionEgress::Bootstrap);
        let mut sessions = BTreeMap::from([(peer.connection, session)]);
        advance_frame_with(
            &mut sessions,
            &mut app,
            1,
            &clock,
            &stop,
            &mut NormalDispatchGate::default(),
            Some((&mut game, 1)),
        )
        .unwrap();
        let session = sessions.get_mut(&peer.connection).unwrap();
        assert!(session.ready_observer());
        let mut first = vec![0; 3 * NODE_BYTES];
        socket.read_exact(&mut first).unwrap();
        for (index, node) in first.chunks_exact(NODE_BYTES).enumerate() {
            assert_eq!(node, &[(index + 1) as u8; NODE_BYTES]);
        }
        let chat = ClientMessage::Chat(c2s::Chat {
            message: b"between".to_vec(),
            ..Default::default()
        })
        .encode();
        let check_stamp = |session: &Session<'_>, socket: &mut TcpStream, marked| {
            socket.write_all(&chat).unwrap();
            wait_until(|| match session.io.try_input() {
                Input::Pending => false,
                Input::Packet(packet) => {
                    assert_eq!(packet.frame, chat);
                    assert_eq!(packet.load_complete_written, marked);
                    true
                }
                _ => panic!("expected chat input"),
            });
        };
        // The writer reads this input after completing the bootstrap job.
        check_stamp(session, &mut socket, false);
        assert_eq!(session.io.backlog(), 0);
        let pending = app.game.clients[0].queue.chain();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0][0], 0x04);
        assert!(matches!(session.egress, Some(SessionEgress::Live)));

        // A full backlog and a refused write below the limit both block dispatch.
        for (unwritten, refused, failures) in [(65_536, false, 1), (65_535, true, 2)] {
            session.io.set_flush_pressure_for_test(unwritten, refused);
            session.flush_egress(&mut game, &mut app);
            assert!(session.ready_observer());
            assert_eq!(session.io.backlog(), unwritten);
            assert_eq!(app.game.clients[0].queue.packets_in_list, failures);
            assert_eq!(app.game.clients[0].queue.chain(), pending);
            assert!(session.movement.latest_write.is_none());
            assert!(matches!(session.egress, Some(SessionEgress::Live)));
        }
        check_stamp(session, &mut socket, false);

        // Admission checks the existing decoded backlog, even when the node is
        // larger than the one byte of remaining capacity.
        session.io.set_flush_pressure_for_test(65_535, false);
        session.flush_egress(&mut game, &mut app);
        let mut node = vec![0; pending[0].len()];
        socket.read_exact(&mut node).unwrap();
        assert_eq!(node, pending[0]);
        let latest = session.movement.latest_write.take().unwrap();
        latest.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(session.io.backlog(), 65_535);
        assert_eq!(app.game.clients[0].queue.packets_in_list, 0);
        assert!(!app.game.clients[0].queue.has_dispatch_head());
        check_stamp(session, &mut socket, true);
        session.io.close();
    });
}

#[test]
fn writer_refusal_disconnects_on_the_third_consecutive_empty_flush() {
    let stop = StopHandle::default();
    let catalogue = Catalogue::default();
    let clock = || 40;
    thread::scope(|scope| {
        let (mut session, _socket) = active_peer(scope, 1, &stop, &clock, &catalogue);
        let peer = session.peer;
        let mut app = Joining {
            peer,
            game: Game::default(),
        };
        let mut game = egress_game::EgressGame::live(0);
        game.admit(&mut app, peer, Client::default(), &[], None)
            .unwrap();
        session.egress = Some(SessionEgress::Live);

        // Without a node to send, a full backlog alone cannot cause a disconnect.
        session.io.set_flush_pressure_for_test(65_536, false);
        for _ in 0..3 {
            session.flush_egress(&mut game, &mut app);
        }
        // A single recovery breaks the writer's streak even with bytes outstanding.
        for refused in [true, true, false, true, true, true] {
            assert!(session.active());
            session.io.set_flush_pressure_for_test(1, refused);
            session.flush_egress(&mut game, &mut app);
            assert_eq!(app.game.clients[0].queue.packets_in_list, 0);
        }
        assert!(matches!(
            session.phase,
            Phase::Closing { broadcast: false, .. }
        ));
    });
}

#[test]
fn failed_flush_notifies_only_unvisited_survivors_in_the_same_pass() {
    use crate::egress::writers::{self, EventMessage};

    struct Roster(Game);

    impl MultiPeerApplication for Roster {
        fn game_flags(&self, _: Peer) -> s2c::GameFlags {
            unreachable!()
        }

        fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
            unreachable!()
        }

        fn save(&mut self, _: Peer) -> io::Result<()> {
            unreachable!()
        }

        fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
            Ok(Vec::new())
        }

        fn live_admit(
            &mut self,
            _: Peer,
            client: Client,
            _: &[ServerMessage],
            _: Option<usize>,
            _: &dyn Fn(&mut Client, &[ServerMessage], Option<usize>) -> io::Result<()>,
        ) -> Result<(), AdmitError> {
            frame::insert_client_at_head(&mut self.0, client);
            Ok(())
        }

        fn live_remove(&mut self, peer: Peer, departure: LiveDeparture) {
            assert_eq!(peer.connection, ConnectionId(3));
            assert_eq!(departure, LiveDeparture::Disconnected(DISCONNECT_TIMED_OUT));
            let event = EventMessage {
                message_type: DISCONNECT_TIMED_OUT,
                ..EventMessage::player_joined(b"Idle", b"account")
            };
            frame::broadcast_event_message(&mut self.0, &event).unwrap();
            let index = self.0.clients.iter().position(|c| c.guid == peer.connection.0 as u32).unwrap();
            frame::broadcast_player_leave(&mut self.0, index);
            frame::remove_client(&mut self.0, index);
        }

        fn live_flush(&mut self, peer: Peer, status: bool, send: &mut dyn FnMut(&[u8]) -> usize) -> flush::FlushOutcome {
            let client = self.0.clients.iter_mut().find(|c| c.guid == peer.connection.0 as u32).unwrap();
            flush::flush_client(&mut client.queue, GameType::OpenHost, status, client.connection_state, &mut |_| {}, send)
        }
    }

    let stop = StopHandle::default();
    let catalogue = Catalogue::default();
    let clock = || 40;
    thread::scope(|scope| {
        let mut game = egress_game::EgressGame::live(0);
        let mut app = Roster(Game::default());
        let mut sessions = BTreeMap::new();
        let mut sockets = BTreeMap::new();
        // Join order differs from connection order. The middle client fails its third send.
        for id in [2, 3, 1] {
            let (mut session, socket) = active_peer(scope, id, &stop, &clock, &catalogue);
            let mut client = Client {
                guid: u32::from(id),
                unit: Some(Default::default()),
                connection_state: frame::STATE_IN_GAME,
                ..Default::default()
            };
            client.queue_packet(&pong().encode());
            if id == 3 {
                session.io.set_flush_pressure_for_test(peer::SOCKET_SEND_BUFFER_BYTES, false);
                client.queue.packets_in_list = 2;
            }
            game.admit(&mut app, session.peer, client, &[], None).unwrap();
            session.egress = Some(SessionEgress::Live);
            sessions.insert(session.peer.connection, session);
            sockets.insert(id, socket);
        }
        let mut dispatch = NormalDispatchGate::default();
        advance_frame_with(&mut sessions, &mut app, 1, &clock, &stop, &mut dispatch, Some((&mut game, 1))).unwrap();
        assert_eq!(game.members(), &[ConnectionId(1), ConnectionId(2)]);
        let notices = app.0.clients[0].queue.chain().concat();
        assert_eq!(notices.len(), 45);
        assert_eq!(&notices[..2], &[0x5A, DISCONNECT_TIMED_OUT]);
        assert_eq!(&notices[40..], writers::remove_client(3).as_slice());
        assert!(!app.0.clients[1].queue.has_dispatch_head());
        let expected = [pong().encode(), notices].concat();
        let mut bytes = vec![0; expected.len()];
        sockets.get_mut(&2).unwrap().read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, expected);

        // The newest client had already flushed its Pong. Its notices go out next time.
        advance_frame_with(&mut sessions, &mut app, 2, &|| 80, &stop, &mut dispatch, Some((&mut game, 2))).unwrap();
        sockets.get_mut(&1).unwrap().read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, expected);
        assert!(app.0.clients.iter().all(|client| !client.queue.has_dispatch_head()));
        for session in sessions.values_mut() {
            session.io.close();
        }
    });
}
