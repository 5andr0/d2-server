use std::sync::{Mutex, atomic::AtomicBool};

use super::*;

const WRITER_JOBS: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueueControl {
    Mixed,
    Invalid,
    Terminal,
}

#[derive(Default)]
struct WriterProbe {
    observation: Option<mpsc::Sender<()>>,
}

impl MultiPeerApplication for WriterProbe {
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

    fn can_defer_ready_observation(&self, message: &ServerMessage) -> bool {
        !matches!(
            message,
            ServerMessage::PlaySound(_) | ServerMessage::Chat(_)
        )
    }

    fn ready_output_receipt(&mut self, _: Peer, _: &[ServerMessage]) -> Option<mpsc::Sender<()>> {
        self.observation.take()
    }

    fn save(&mut self, _: Peer) -> io::Result<()> {
        Ok(())
    }
}

fn cue() -> ServerMessage {
    ServerMessage::PlaySound(s2c::PlaySound {
        unit_type: 2,
        unit_id: 0x1122_3344,
        sound: 0x1234,
    })
}

fn removal(unit_id: u32) -> ServerMessage {
    ServerMessage::RemoveUnit(s2c::RemoveUnit {
        unit_type: 0,
        unit_id,
    })
}

fn oversized_observation() -> ServerMessage {
    ServerMessage::Chat(s2c::Chat {
        chat_type: 0,
        language: 0,
        unit_type: 0,
        unit_id: 1,
        message_color: 0,
        name_color: 0,
        name: b"Probe".to_vec(),
        message: vec![b'x'; crate::transport::QUEUED_PACKET_BYTES],
    })
}

#[test]
fn full_writer_rejects_mixed_and_invalid_output_but_reserves_terminal() {
    for case in [
        QueueControl::Mixed,
        QueueControl::Invalid,
        QueueControl::Terminal,
    ] {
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

        thread::scope(|scope| {
            let (owner, mut client) =
                active_peer_with_compression(scope, 1, &stop, &clock, &catalogue, Compression::Raw);
            let id = owner.peer.connection;
            let mut sessions = BTreeMap::from([(id, owner)]);
            let mut app = WriterProbe::default();
            let mut gate = NormalDispatchGate::default();

            advance_frame(&mut sessions, &mut app, 1, &|| 40, &stop, &mut gate).unwrap();
            assert_eq!(one_byte(&mut client), 0x04);
            client
                .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                .unwrap();
            let catalogue_end = hosted_games(None, 0)[1].as_ref().unwrap().encode();
            let mut fence = vec![0; catalogue_end.len()];
            client.read_exact(&mut fence).unwrap();
            assert_eq!(fence, catalogue_end);
            advance_frame(&mut sessions, &mut app, 2, &|| 80, &stop, &mut gate).unwrap();
            let owner = sessions.get_mut(&id).unwrap();
            assert!(owner.ready_observer());

            pause_next.store(true, Ordering::Release);
            client.write_all(&route_walk(86).encode()).unwrap();
            paused.recv_timeout(TIMEOUT).unwrap();

            let mut expected = Vec::new();
            for unit_id in 1..=WRITER_JOBS {
                let message = removal(unit_id);
                expected.extend(message.encode());
                assert!(owner.send_ready_output(vec![message], &mut app), "{case:?}");
            }
            let (written, excess) = mpsc::channel();
            assert_eq!(
                owner.io.send_observations(vec![cue()], written, None),
                Err(WriterQueueError::Full)
            );
            assert_eq!(excess.try_recv(), Err(TryRecvError::Disconnected));

            let latest =
                |owner: &Session<'_>| owner.movement.latest_write.as_ref().unwrap().try_recv();
            assert_eq!(latest(owner), Err(TryRecvError::Empty));

            let (notice, observation_ack) = mpsc::channel();
            app.observation = Some(notice);
            match case {
                QueueControl::Mixed => {
                    owner.dispatch_ready_output(vec![cue(), removal(99)], false, &mut app);
                    assert!(
                        app.observation.is_none(),
                        "mixed output needs the application receipt"
                    );
                    assert_eq!(observation_ack.try_recv(), Err(TryRecvError::Disconnected));
                }
                QueueControl::Invalid => {
                    let invalid = oversized_observation();
                    assert!(invalid.encode().len() > crate::transport::QUEUED_PACKET_BYTES);
                    let (written, invalid_ack) = mpsc::channel();
                    assert_eq!(
                        owner
                            .io
                            .send_observations(vec![invalid.clone()], written, None),
                        Err(WriterQueueError::Invalid)
                    );
                    assert_eq!(invalid_ack.try_recv(), Err(TryRecvError::Disconnected));
                    owner.dispatch_ready_output(vec![invalid], false, &mut app);
                    assert_eq!(observation_ack.try_recv(), Err(TryRecvError::Empty));
                }
                QueueControl::Terminal => {
                    owner.write_terminal(
                        Terminal::CloseAfterWrite,
                        vec![Frame::Packet(exit_successful())],
                    );
                }
            }

            // Check before releasing the writer to distinguish a retained
            // pending receipt from an unadmitted replacement whose sender dropped.
            assert_eq!(latest(owner), Err(TryRecvError::Empty), "{case:?}");
            if case == QueueControl::Terminal {
                let Phase::Writing {
                    step: Terminal::CloseAfterWrite,
                    ack,
                } = &owner.phase
                else {
                    panic!("terminal admission failed with eight ordinary jobs");
                };
                assert_eq!(ack.try_recv(), Err(TryRecvError::Empty));
                release.send(()).unwrap();
                expected.push(0x06);
                let mut wire = vec![0; expected.len()];
                client.read_exact(&mut wire).unwrap();
                assert_eq!(wire, expected);
                ack.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(latest(owner), Ok(()));
                owner.close(false);
            } else {
                assert!(
                    matches!(
                        owner.phase,
                        Phase::Closing {
                            broadcast: false,
                            cause: DepartureCause::Other
                        }
                    ),
                    "{case:?}"
                );
                release.send(()).unwrap();
                assert_eq!(
                    owner
                        .movement
                        .latest_write
                        .as_ref()
                        .unwrap()
                        .recv_timeout(TIMEOUT),
                    Err(mpsc::RecvTimeoutError::Disconnected),
                    "{case:?}"
                );
            }
        });
    }
}
