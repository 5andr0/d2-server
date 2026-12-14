use std::sync::{Mutex, atomic::AtomicBool};

use super::*;

const WRITER_JOBS: u32 = 8;
const SOUND: [u8; 8] = [0x2c, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12];

fn removal(unit_id: u32) -> ServerMessage {
    ServerMessage::RemoveUnit(s2c::RemoveUnit {
        unit_type: 0,
        unit_id,
    })
}

struct CueProbe {
    due: Option<ServerMessage>,
    following: ServerMessage,
}

impl MultiPeerApplication for CueProbe {
    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        unreachable!()
    }

    fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
        unreachable!()
    }

    fn owner_ready_for_load_complete(&self, _: Peer) -> bool {
        true
    }

    fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        Ok(Vec::new())
    }

    fn observe_ready_peers(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
    ) -> Vec<PeerReply> {
        let message = match frame {
            3 => self.due.take(),
            4 => Some(self.following.clone()),
            _ => None,
        };
        message.map_or_else(Vec::new, |message| {
            let to = peers
                .next()
                .expect("expected the exact written-ready owner")
                .connection;
            assert!(peers.next().is_none());
            vec![PeerReply { to, message }]
        })
    }

    fn can_defer_ready_observation(&self, message: &ServerMessage) -> bool {
        message.encode() != SOUND
    }

    fn save(&mut self, _: Peer) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn cue_only_full_writer_keeps_prior_receipt_and_sends_next_established_batch() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let stop = StopHandle::default();
        let catalogue = Catalogue::default();
        let pause_next = AtomicBool::new(false);
        let (entered, paused) = mpsc::channel();
        let (release, permit) = mpsc::channel();
        let permit = Mutex::new(permit);
        let clock = || {
            if pause_next.swap(false, Ordering::AcqRel) {
                entered.send(()).unwrap();
                permit.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
            }
            0
        };
        let expect = |socket: &mut TcpStream, groups: &[Vec<u8>]| {
            let wire = leave_test_wire(compression, groups);
            let mut actual = vec![0; wire.len()];
            socket.read_exact(&mut actual).unwrap();
            assert_eq!(actual, wire, "{compression:?}");
        };
        let fence = |socket: &mut TcpStream| {
            socket
                .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                .unwrap();
            expect(
                socket,
                &[hosted_games(None, 0)[1].as_ref().unwrap().encode()],
            );
        };

        thread::scope(|scope| {
            let (owner, mut client) =
                active_peer_with_compression(scope, 1, &stop, &clock, &catalogue, compression);
            let id = owner.peer.connection;
            let mut sessions = BTreeMap::from([(id, owner)]);
            let sound = ServerMessage::PlaySound(s2c::PlaySound {
                unit_type: 2,
                unit_id: 0x1122_3344,
                sound: 0x1234,
            });
            assert_eq!(sound.encode(), SOUND);
            let mut app = CueProbe {
                due: Some(sound),
                following: removal(99),
            };
            let mut gate = NormalDispatchGate::default();

            advance_frame(&mut sessions, &mut app, 1, &|| 40, &stop, &mut gate).unwrap();
            expect(&mut client, &[vec![0x04]]);
            fence(&mut client);
            advance_frame(&mut sessions, &mut app, 2, &|| 80, &stop, &mut gate).unwrap();
            assert!(sessions[&id].ready_observer());

            // The input clock pauses the writer before it can drain any new
            // job. The channel handshake is the barrier, even on Raw.
            pause_next.store(true, Ordering::Release);
            client.write_all(&route_walk(86).encode()).unwrap();
            paused.recv_timeout(TIMEOUT).unwrap();

            let mut queued = Vec::new();
            for unit_id in 1..=WRITER_JOBS {
                let owner = sessions.get_mut(&id).unwrap();
                let message = removal(unit_id);
                queued.push(message.encode());
                assert!(owner.send_ready_output(vec![message], &mut app));
            }
            // Probe the ordinary capacity directly. This failed untracked job
            // cannot change the prior tracked receipt.
            assert!(!sessions[&id].io.send(Vec::new(), vec![removal(98)], None));
            assert_eq!(
                sessions[&id]
                    .movement
                    .latest_write
                    .as_ref()
                    .unwrap()
                    .try_recv(),
                Err(TryRecvError::Empty)
            );
            dispatch_observations(
                &mut sessions,
                &mut app,
                3,
                Vec::new(),
                &BTreeMap::new(),
                &stop,
            );
            let owner = &sessions[&id];
            let remained_ready = owner.ready_observer();
            let pending = owner.movement.latest_write.as_ref().map(Receiver::try_recv);
            let deferred = owner.movement.deferred_output.is_empty();

            // Release before checking acceptance so an expected failure never
            // strands the scoped writer at the barrier.
            release.send(()).unwrap();
            assert!(
                remained_ready,
                "{compression:?}: optional sound closed a ready owner"
            );
            assert_eq!(pending, Some(Err(TryRecvError::Empty)));
            assert!(deferred);
            assert!(app.due.is_none());
            expect(&mut client, &queued);
            fence(&mut client);
            assert_eq!(
                sessions[&id]
                    .movement
                    .latest_write
                    .as_ref()
                    .unwrap()
                    .try_recv(),
                Ok(())
            );

            dispatch_observations(
                &mut sessions,
                &mut app,
                4,
                Vec::new(),
                &BTreeMap::new(),
                &stop,
            );
            expect(&mut client, &[app.following.encode()]);
            fence(&mut client);
            assert_eq!(
                sessions[&id]
                    .movement
                    .latest_write
                    .as_ref()
                    .unwrap()
                    .try_recv(),
                Ok(())
            );
            sessions.get_mut(&id).unwrap().close(false);
        });
    }
}
