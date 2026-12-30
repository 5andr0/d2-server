//! Use explicit frame times so socket scheduling cannot satisfy a lockstep timeout.

use super::*;
use crate::egress::{
    flush::{self, GameType},
    frame::{Client, STATE_IN_GAME},
    queue::{NODE_BYTES, PacketQueue},
};

#[derive(Default)]
struct OpenQueue(PacketQueue);

impl MultiPeerApplication for OpenQueue {
    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        unreachable!()
    }

    fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
        unreachable!()
    }

    fn save(&mut self, _: Peer) -> io::Result<()> {
        unreachable!()
    }

    fn advance(&mut self, _: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        assert!(inputs.is_empty());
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
        self.0 = client.queue;
        Ok(())
    }

    fn live_queue(&mut self, _: Peer, messages: &[ServerMessage]) {
        for message in messages {
            self.0.queue_message(message);
        }
    }

    fn live_pong_pending(&self, _: Peer) -> bool {
        self.0.pong_pending()
    }

    fn live_flush(
        &mut self,
        _: Peer,
        status: bool,
        send: &mut dyn FnMut(&[u8]) -> usize,
    ) -> flush::FlushOutcome {
        flush::flush_client(
            &mut self.0,
            GameType::OpenHost,
            status,
            STATE_IN_GAME,
            &mut |_| {},
            send,
        )
    }
}

#[test]
fn fourth_node_pong_steps_the_next_open_frame_then_waits_for_ping() {
    let stop = StopHandle::default();
    let catalogue = Catalogue::default();
    let clock = || 40;
    thread::scope(|scope| {
        let (mut owner, mut socket) =
            active_peer_with_pongs(scope, 1, &stop, &clock, &catalogue, Compression::Raw, true);
        let peer = owner.peer;
        let id = peer.connection;
        owner.egress = Some(SessionEgress::Live);
        let mut sessions = BTreeMap::from([(id, owner)]);
        let mut app = OpenQueue::default();
        let mut game = egress_game::EgressGame::live(0);
        let mut client = Client::default();
        for tag in 1..=3 {
            client.queue_packet(&[tag; NODE_BYTES]);
        }
        game.admit(&mut app, peer, client, &[], None).unwrap();
        socket
            .write_all(&MoveCommand::Ping { tick: 2, delay: 0 }.encode())
            .unwrap();
        wait_until(|| sessions[&id].io.ping_waiting());

        let mut dispatch = NormalDispatchGate::default();
        let mut lockstep = Lockstep::new();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(!lockstep.hold(start, &sessions, Some(&game), &app));
        lockstep.ran(start);
        advance_frame_with(
            &mut sessions,
            &mut app,
            1,
            &clock,
            &stop,
            &mut dispatch,
            Some((&mut game, 1)),
        )
        .unwrap();
        let mut first = [0; 3 * NODE_BYTES];
        socket.read_exact(&mut first).unwrap();
        for (i, node) in first.chunks_exact(NODE_BYTES).enumerate() {
            assert_eq!(node, &[(i + 1) as u8; NODE_BYTES]);
        }
        assert!(!sessions[&id].io.ping_waiting());
        assert!(!sessions[&id].pongs_pending());
        assert_eq!(app.0.chain(), [pong().encode()]);
        assert!(lockstep.hold(at(41), &sessions, Some(&game), &app));
        assert!(!lockstep.hold(at(42), &sessions, Some(&game), &app));
        lockstep.ran(at(42));
        advance_frame_with(
            &mut sessions,
            &mut app,
            2,
            &|| 82,
            &stop,
            &mut dispatch,
            Some((&mut game, 2)),
        )
        .unwrap();
        let mut delivered = vec![0; pong().encode().len()];
        socket.read_exact(&mut delivered).unwrap();
        assert_eq!(delivered, pong().encode());
        assert!(lockstep.hold(at(84), &sessions, Some(&game), &app));
        sessions.get_mut(&id).unwrap().io.close();
    });
}

#[test]
fn pending_pongs_follow_only_reachable_nodes_across_failure_and_reuse() {
    let mut queue = PacketQueue::new();
    let dispatch = |queue: &mut PacketQueue, accept| {
        flush::flush_client(
            queue,
            GameType::OpenHost,
            false,
            STATE_IN_GAME,
            &mut |_| unreachable!(),
            &mut |bytes| if accept { bytes.len() } else { 0 },
        )
    };

    // Raw payloads can contain a complete Pong without being a heartbeat.
    queue.queue(&pong().encode());
    assert!(!queue.pong_pending());
    queue.queue(&[1; NODE_BYTES]);
    queue.queue_message(&pong());
    assert!(queue.pong_pending());
    assert_eq!(dispatch(&mut queue, false).sent, 0);
    assert!(!queue.pong_pending()); // The failed head detached its successors.
    queue.queue_message(&pong());
    queue.queue(&[2; NODE_BYTES]);
    assert_eq!(dispatch(&mut queue, false).sent, 0);
    assert!(queue.pong_pending()); // The failed head itself carries a Pong.
    assert_eq!(dispatch(&mut queue, true).sent, 1);
    assert!(!queue.pong_pending());
    let allocated = queue.allocated();
    queue.queue(&[3]);
    assert_eq!(queue.allocated(), allocated);
    assert!(!queue.pong_pending());

    queue.queue_message(&pong());
    assert_eq!(dispatch(&mut queue, false).sent, 0);
    assert!(queue.pong_pending());
    queue.queue(&[4]); // The failed singleton has no tail and becomes orphaned.
    assert!(!queue.pong_pending());
    assert_eq!(queue.chain(), [vec![4]]);
}

#[test]
fn closed_game_keeps_the_failed_pong_until_retry() {
    let peer = Peer {
        identity: PeerIdentity(1),
        connection: ConnectionId(1),
    };
    let id = peer.connection;
    let mut app = PongProbe::default();
    let mut game = egress_game::EgressGame::new(0);
    game.admit(&mut app, peer, Client::default(), &[], None).unwrap();
    game.flush(&mut app, id, false);
    game.queue(&mut app, id, &[pong(), exit_successful()]);
    game.flush_with(&mut app, id, false, &mut |_| 0);
    assert!(game.pong_pending(&app, id));
    assert!(!game.pong_pending(&app, ConnectionId(2)));
    let (nodes, _) = game.flush(&mut app, id, false);
    assert_eq!(nodes, [[pong().encode(), exit_successful().encode()].concat()]);
    assert!(!game.pong_pending(&app, id));
}
