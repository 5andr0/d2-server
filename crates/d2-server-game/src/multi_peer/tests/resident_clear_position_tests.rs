use d2_gs::movement::UnitUpdate;

use super::*;

const CLEAR: s2c::EndState = s2c::EndState {
    unit_type: 1,
    unit_id: 0x1122_3344,
    state: 42,
};
const CLEAR_BYTES: [u8; 7] = [0xa9, 1, 0x44, 0x33, 0x22, 0x11, 42];
const POSITION_BYTES: [u8; 22] = [
    0x16, 0x16, 0, 1, 0, 2, 0, 0, 0, 88, 0, 117, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const PONG_BYTES: [u8; 33] = {
    let mut bytes = [0; 33];
    bytes[0] = 0x8f;
    bytes
};

#[derive(Default)]
struct ObservationProbe {
    messages: Vec<PeerReply>,
    proposal: Option<ResidentClearPosition>,
    receipts: Vec<(Peer, Vec<ServerMessage>, mpsc::Receiver<()>)>,
}

impl ObservationProbe {
    fn seed(&mut self, to: ConnectionId, messages: &[ServerMessage]) {
        self.messages = messages
            .iter()
            .cloned()
            .map(|message| PeerReply { to, message })
            .collect();
    }

    fn expect_receipt(&mut self, peer: Peer, expected: &[ServerMessage]) {
        self.expect_receipts(peer, &[expected]);
    }

    fn expect_receipts(&mut self, peer: Peer, expected: &[&[ServerMessage]]) {
        assert_eq!(self.receipts.len(), expected.len());
        for ((recipient, batch, receipt), wanted) in self.receipts.drain(..).zip(expected) {
            assert_eq!(recipient, peer);
            assert_eq!(batch.as_slice(), *wanted);
            receipt.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(
                receipt.recv_timeout(TIMEOUT),
                Err(mpsc::RecvTimeoutError::Disconnected)
            );
        }
    }
}

impl MultiPeerApplication for ObservationProbe {
    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        unreachable!("the peer is already bootstrapped")
    }

    fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
        unreachable!("the peer is already bootstrapped")
    }

    fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        unreachable!("this fixture drives the observation phase directly")
    }

    fn save(&mut self, _: Peer) -> io::Result<()> {
        Ok(())
    }

    fn observe_ready_peers(&mut self, _: u32, _: &mut dyn Iterator<Item = Peer>) -> Vec<PeerReply> {
        std::mem::take(&mut self.messages)
    }

    fn take_resident_clear_position(&mut self, _: u32) -> Option<ResidentClearPosition> {
        self.proposal.take()
    }

    fn ready_output_receipt(
        &mut self,
        peer: Peer,
        messages: &[ServerMessage],
    ) -> Option<mpsc::Sender<()>> {
        let (sender, receiver) = mpsc::channel();
        self.receipts.push((peer, messages.to_vec(), receiver));
        Some(sender)
    }
}

fn chat(width: usize, marker: u8) -> (ServerMessage, Vec<u8>) {
    let message = ServerMessage::Chat(s2c::Chat {
        name: vec![marker],
        message: vec![1; width - 13],
        ..Default::default()
    });
    let mut bytes = vec![0x26, 0, 0, 0, 0, 0, 0, 0, 0, 0, marker, 0];
    bytes.extend(std::iter::repeat_n(1, width - 13));
    bytes.push(0);
    assert_eq!(message.encode(), bytes);
    (message, bytes)
}

fn compressed_capacity_head(fits: bool) -> Vec<u8> {
    // Default Huffman table derivation. The chat text is repeated 0x01,
    // so the compressed rows can be written as literal runs.
    let mut frame = vec![0xf0, if fits { 0xfe } else { 0xf7 }];
    frame.extend([
        0x04, 0x0e, 0x29, 0x88, 0xa1, 0xc9, 0xa8, 0x7e, 0x1e, 0x7f, 0xc5, 0x1b,
    ]);
    frame.extend([0xbb; 113]);
    frame.extend([0xbc, 0x3c, 0xff, 0x8a, 0x57]);
    frame.extend([0x77; 114]);
    if fits {
        frame.extend([0x9b, 0x1b, 0x5e, 0xbf, 0x2b, 0xc6, 0xef, 0xfc]);
    } else {
        frame.push(0x78);
    }
    frame
}

#[track_caller]
fn expect_wire(client: &mut TcpStream, expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    client.read_exact(&mut actual).unwrap();
    assert_eq!(actual.as_slice(), expected);
}

fn take_write_receipt(session: &mut Session<'_>) {
    session
        .movement
        .latest_write
        .take()
        .expect("one existing movement write receipt")
        .recv_timeout(TIMEOUT)
        .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum Miss {
    HeldPong,
    DeferredCorrection,
    Correction,
    ReplyBudget,
    EmptyBatch,
    ReplacedPrimary,
    ReplacedSibling,
    LoadingSibling,
    SiblingWriterEnded,
}

#[test]
fn paired_resident_clear_position_preserves_head_capacity_and_observation_fifo() {
    let later = ServerMessage::EndState(s2c::EndState { state: 43, ..CLEAR });
    let mut later_bytes = CLEAR_BYTES;
    later_bytes[6] = 43;
    let (successor, successor_bytes) = chat(33, b'C');
    let mut successor_frame = vec![0x0f, 0x0f, 0x3f, 0xe4, 0xfb];
    successor_frame.extend([0xbb; 9]);
    successor_frame.push(0xbc);
    let pong_frame = [0x07, 0x1f, 0x7f, 0xff, 0xff, 0xff, 0xc0];

    for compression in [Compression::Raw, Compression::Huffman] {
        let stop = StopHandle::default();
        let catalogue = Catalogue::default();
        let clock = || 0;
        std::thread::scope(|scope| {
            let (mut owner, mut primary) =
                active_peer_with_pongs(scope, 1, &stop, &clock, &catalogue, compression, false);
            let (mut sibling, mut secondary) =
                active_peer_with_pongs(scope, 2, &stop, &clock, &catalogue, compression, false);
            owner.load_complete = OwnerLoadComplete::Written;
            sibling.load_complete = OwnerLoadComplete::Written;
            let recipient = owner.peer;
            let sibling_peer = sibling.peer;
            let id = recipient.connection;
            let mut sessions = BTreeMap::from([(id, owner), (sibling_peer.connection, sibling)]);
            let mut app = ObservationProbe::default();
            let proposal = || ResidentClearPosition {
                recipient,
                sibling: sibling_peer,
                clear: CLEAR,
                position: UnitUpdate {
                    unit_type: 0,
                    unit_id: 2,
                    position: d2_gs::d2gs::Position { x: 88, y: 117 },
                },
            };
            let mut frame = 17;
            let empty = BTreeMap::new();

            let (wide, wide_bytes) = chat(510, b'W');
            let clear = ServerMessage::EndState(CLEAR);
            assert_eq!(
                peer::pack_observations(vec![wide, clear.clone()], Some(&proposal())).unwrap(),
                [wide_bytes, CLEAR_BYTES.to_vec()],
                "a clear in the successor cannot authorize the head"
            );
            let ordinary_position =
                ServerMessage::Motion(ServerMotion::UnitUpdates(vec![proposal().position]));
            assert_eq!(
                peer::pack_observations(vec![clear, ordinary_position], Some(&proposal())).unwrap(),
                [[CLEAR_BYTES.as_slice(), POSITION_BYTES.as_slice()].concat()],
                "the ordinary sibling movement record already reports this unit"
            );

            let (first, first_bytes) = chat(241, b'A');
            for (head_bytes, due_pong) in [(490, true), (491, false)] {
                frame += 1;
                let fits = head_bytes == 490;
                let (second, second_bytes) = chat(head_bytes - CLEAR_BYTES.len() - 241, b'B');
                let batch = [
                    ServerMessage::EndState(CLEAR),
                    first.clone(),
                    second,
                    successor.clone(),
                ];
                let mut head = [CLEAR_BYTES.as_slice(), &first_bytes, &second_bytes].concat();
                assert_eq!(head.len(), head_bytes);
                if fits {
                    head.extend(POSITION_BYTES);
                    assert_eq!(head.len(), 512);
                }
                let cue = proposal();
                let groups = [head, successor_bytes.clone()];
                assert_eq!(
                    peer::pack_observations(batch.to_vec(), Some(&cue)).unwrap(),
                    groups
                );

                if due_pong {
                    let owner = sessions.get_mut(&id).unwrap();
                    owner.active_pongs = 1;
                    owner.dispatch(Vec::new(), true, &app);
                    assert!(!owner.pongs_pending());
                }
                app.seed(id, &batch);
                app.proposal = Some(cue);
                dispatch_observations(&mut sessions, &mut app, frame, Vec::new(), &empty, &stop);
                assert!(app.proposal.is_none());
                let (pong, mut wire): (&[u8], Vec<u8>) = match compression {
                    Compression::Raw => (&PONG_BYTES, groups.concat()),
                    Compression::Huffman => (
                        &pong_frame,
                        [compressed_capacity_head(fits), successor_frame.clone()].concat(),
                    ),
                };
                if due_pong {
                    wire.splice(..0, pong.iter().copied());
                }
                expect_wire(&mut primary, &wire);
                app.expect_receipt(recipient, &batch);
                take_write_receipt(sessions.get_mut(&id).unwrap());

                // A fresh clear with spare capacity exposes any carried-over proposal.
                frame += 1;
                let next = [ServerMessage::EndState(CLEAR), later.clone()];
                app.seed(id, &next);
                dispatch_observations(&mut sessions, &mut app, frame, Vec::new(), &empty, &stop);
                expect_wire(
                    &mut primary,
                    &leave_test_wire(compression, &[[CLEAR_BYTES, later_bytes].concat()]),
                );
                app.expect_receipt(recipient, &next);
                take_write_receipt(sessions.get_mut(&id).unwrap());
            }

            for miss in [
                Miss::HeldPong,
                Miss::DeferredCorrection,
                Miss::Correction,
                Miss::ReplyBudget,
                Miss::EmptyBatch,
                Miss::ReplacedPrimary,
                Miss::ReplacedSibling,
                Miss::LoadingSibling,
                Miss::SiblingWriterEnded,
            ] {
                frame += 1;
                let mut cue = proposal();
                match miss {
                    Miss::ReplacedPrimary => cue.recipient.connection = ConnectionId(41),
                    Miss::ReplacedSibling => cue.sibling.connection = ConnectionId(42),
                    _ => {}
                }
                app.proposal = Some(cue);
                let mut batch = Vec::new();
                let mut expected = Vec::new();
                let mut corrections = Vec::new();
                if matches!(miss, Miss::DeferredCorrection | Miss::Correction) {
                    let correction = ServerMessage::Reassign(s2c::Reassign {
                        unit_type: 0,
                        unit_id: 1,
                        x: 89,
                        y: 117,
                        reassign: 1,
                    });
                    corrections.push(PeerReply {
                        to: id,
                        message: correction.clone(),
                    });
                    batch.push(correction);
                    expected.extend([0x15, 0, 1, 0, 0, 0, 89, 0, 117, 0, 1]);
                }
                if !matches!(miss, Miss::EmptyBatch) {
                    let clear = ServerMessage::EndState(CLEAR);
                    app.seed(id, std::slice::from_ref(&clear));
                    batch.push(clear);
                    expected.extend(CLEAR_BYTES);
                }
                let normal_counts = if matches!(miss, Miss::ReplyBudget) {
                    BTreeMap::from([(id, MAX_REPLIES_PER_PEER - 1)])
                } else {
                    BTreeMap::new()
                };
                if matches!(miss, Miss::HeldPong | Miss::DeferredCorrection) {
                    sessions.get_mut(&id).unwrap().active_pongs = 1;
                }
                if matches!(miss, Miss::LoadingSibling) {
                    sessions
                        .get_mut(&sibling_peer.connection)
                        .unwrap()
                        .load_complete = OwnerLoadComplete::Unsent;
                }
                let writer_ended = matches!(miss, Miss::SiblingWriterEnded);
                if writer_ended {
                    let sibling = &sessions[&sibling_peer.connection];
                    assert_eq!(sibling.peer, sibling_peer);
                    // State-model control for WriterFinished's publication before
                    // the still-live handler returns. Only this atomic changes.
                    assert!(!sibling.io.swap_writer_ended_for_test(true));
                    assert!(sibling.ready_observer());
                }
                dispatch_observations(
                    &mut sessions,
                    &mut app,
                    frame,
                    corrections,
                    &normal_counts,
                    &stop,
                );
                if writer_ended {
                    let sibling = &sessions[&sibling_peer.connection];
                    assert!(sibling.io.swap_writer_ended_for_test(false));
                    assert!(sibling.ready_observer());
                }
                assert!(app.proposal.is_none(), "{miss:?} must consume the proposal");
                if matches!(miss, Miss::LoadingSibling) {
                    sessions
                        .get_mut(&sibling_peer.connection)
                        .unwrap()
                        .load_complete = OwnerLoadComplete::Written;
                }
                if matches!(miss, Miss::DeferredCorrection) {
                    let owner = sessions.get_mut(&id).unwrap();
                    assert_eq!(owner.active_pongs, 1);
                    assert_eq!(owner.movement.deferred_output, batch);
                    assert!(owner.movement.latest_write.is_none());
                    assert!(app.receipts.is_empty());
                    owner.dispatch(Vec::new(), true, &app);
                    // No correction or pending Pong on this frame. Only the
                    // older deferred output can suppress the fresh proposal.
                    assert_eq!(owner.active_pongs, 0);
                    frame += 1;
                    let fresh = [ServerMessage::EndState(CLEAR), later.clone()];
                    app.seed(id, &fresh);
                    app.proposal = Some(proposal());
                    dispatch_observations(
                        &mut sessions,
                        &mut app,
                        frame,
                        Vec::new(),
                        &empty,
                        &stop,
                    );
                    assert!(app.proposal.is_none());
                    expect_wire(
                        &mut primary,
                        &leave_test_wire(
                            compression,
                            &[
                                PONG_BYTES.to_vec(),
                                expected,
                                [CLEAR_BYTES, later_bytes].concat(),
                            ],
                        ),
                    );
                    app.expect_receipts(recipient, &[&batch, &fresh]);
                    take_write_receipt(sessions.get_mut(&id).unwrap());
                } else if matches!(miss, Miss::EmptyBatch) {
                    assert!(sessions[&id].movement.latest_write.is_none());
                    assert!(app.receipts.is_empty());
                } else {
                    expect_wire(&mut primary, &leave_test_wire(compression, &[expected]));
                }
                if !batch.is_empty() && !matches!(miss, Miss::DeferredCorrection) {
                    app.expect_receipt(recipient, &batch);
                    take_write_receipt(sessions.get_mut(&id).unwrap());
                }

                if matches!(miss, Miss::HeldPong) {
                    // With no correction, the clear must already be on the
                    // wire by itself. A Pong fence detects an extra Raw tail.
                    let owner = sessions.get_mut(&id).unwrap();
                    assert_eq!(owner.active_pongs, 1);
                    assert!(owner.movement.deferred_output.is_empty());
                    owner.dispatch(Vec::new(), true, &app);
                    expect_wire(
                        &mut primary,
                        &leave_test_wire(compression, &[PONG_BYTES.to_vec()]),
                    );
                    assert!(app.receipts.is_empty());
                    take_write_receipt(owner);
                }

                frame += 1;
                let next = [ServerMessage::EndState(CLEAR), later.clone()];
                app.seed(id, &next);
                dispatch_observations(&mut sessions, &mut app, frame, Vec::new(), &empty, &stop);
                expect_wire(
                    &mut primary,
                    &leave_test_wire(compression, &[[CLEAR_BYTES, later_bytes].concat()]),
                );
                app.expect_receipt(recipient, &next);
                take_write_receipt(sessions.get_mut(&id).unwrap());

                if writer_ended {
                    // The preceding fresh status fenced any unexpected Raw tail.
                    // With the flag restored, the identical clear and a fresh
                    // proposal must append under the same eligibility conditions.
                    frame += 1;
                    let clear = [ServerMessage::EndState(CLEAR)];
                    app.seed(id, &clear);
                    app.proposal = Some(proposal());
                    dispatch_observations(
                        &mut sessions,
                        &mut app,
                        frame,
                        Vec::new(),
                        &empty,
                        &stop,
                    );
                    let combined = [CLEAR_BYTES.as_slice(), POSITION_BYTES.as_slice()].concat();
                    expect_wire(&mut primary, &leave_test_wire(compression, &[combined]));
                    app.expect_receipt(recipient, &clear);
                    take_write_receipt(sessions.get_mut(&id).unwrap());
                }
            }

            // Close after the fresh status fences. EOF checks both streams
            // for extra frames without a buffered decoder or a quiet timeout.
            for session in sessions.values_mut() {
                session.close(false);
            }
            let mut drain = Drain::default();
            wait_until(|| {
                retire_finished(
                    &mut sessions,
                    &mut app,
                    &mut drain,
                    &stop,
                    &catalogue,
                    false,
                );
                sessions.is_empty()
            });
            assert!(drain.error.is_none());
            assert_eq!(primary.read(&mut [0]).unwrap(), 0);
            assert_eq!(secondary.read(&mut [0]).unwrap(), 0);
        });
    }
}
