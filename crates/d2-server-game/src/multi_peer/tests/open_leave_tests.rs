//! A committed open-game leave owns its save through the last queued state command.

use std::net::Shutdown;

use super::*;
use crate::save_transfer::{SAVE_PART_LEN, SaveTransfer};
use crate::transport::MAX_WRITE_FRAMES;

struct OpenLeave<'a> {
    peer: Peer,
    stop_during_advance: Option<&'a StopHandle>,
    parts: Option<Vec<s2c::SavePart>>,
    finalized: Vec<Peer>,
    departures: Vec<(Peer, DepartureCause)>,
}

impl MultiPeerApplication for OpenLeave<'_> {
    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        unreachable!()
    }

    fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
        unreachable!()
    }

    fn advance(&mut self, _: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        assert!(inputs.is_empty());
        if let Some(stop) = self.stop_during_advance {
            stop.request_stop();
        }
        Ok(vec![PeerReply {
            to: self.peer.connection,
            message: ServerMessage::LoadComplete(s2c::LoadComplete {}),
        }])
    }

    fn leave_save_parts(&mut self, peer: Peer) -> io::Result<Vec<s2c::SavePart>> {
        assert_eq!(peer, self.peer);
        Ok(self.parts.take().expect("only one leave save"))
    }

    fn stop_ends_open_game(&self) -> bool {
        true
    }

    fn shutdown_save_parts(&mut self, _: Peer) -> io::Result<Vec<s2c::SavePart>> {
        panic!("shutdown must skip a committed leave")
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.finalized.push(peer);
        Ok(())
    }

    fn retire(&mut self, peer: Peer) -> io::Result<()> {
        assert_eq!(self.finalized, [peer]);
        self.departures.push((peer, DepartureCause::Graceful));
        Ok(())
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: DepartureCause) {
        self.departures.push((peer, cause));
    }
}

#[derive(Clone, Copy)]
enum Scenario {
    StopDuringAdvance,
    LateInput { half_close: bool },
    Rejoin,
    OverBudget,
    NativeSave,
}

fn save_parts(count: usize) -> Vec<s2c::SavePart> {
    // Include a short final part so the stream must reach the declared byte count.
    let size = (count - 1) * SAVE_PART_LEN + 51;
    let data: Vec<_> = (0..size).map(|i| (i % 251) as u8).collect();
    let mut transfer = SaveTransfer::default();
    transfer.save_to_buffer(&data).unwrap();
    let mut parts = Vec::new();
    transfer.drain(|part| {
        parts.push(part.clone());
        true
    });
    assert_eq!(parts.len(), count);
    parts
}

fn open_leave(compression: Compression, scenario: Scenario) {
    let stop = StopHandle::default();
    let catalogue = Catalogue {
        open_d2r_profile: matches!(scenario, Scenario::NativeSave).then_some(d2r_tests::PROFILE),
        ..Catalogue::default()
    };
    let clock = || 40;
    thread::scope(|scope| {
        let (mut session, mut client) =
            active_peer_with_compression(scope, 1, &stop, &clock, &catalogue, compression);
        let peer = session.peer;
        let id = peer.connection;
        // The oversized case fits until the queued tail is counted.
        let over_budget = matches!(scenario, Scenario::OverBudget);
        let parts = save_parts(match scenario {
            Scenario::OverBudget => MAX_WRITE_FRAMES - 1,
            Scenario::NativeSave => MAX_WRITE_FRAMES + 1,
            _ => 4,
        });
        let mut groups: Vec<_> = parts
            .iter()
            .cloned()
            .map(|part| ServerMessage::SavePart(part).encode())
            .collect();
        groups.extend([vec![0xb0], vec![0x04, 0x05, 0x06]]);

        let stopping = matches!(scenario, Scenario::StopDuringAdvance);
        let mut app = OpenLeave {
            peer,
            stop_during_advance: stopping.then_some(&stop),
            parts: Some(parts),
            finalized: Vec::new(),
            departures: Vec::new(),
        };
        let mut game = egress_game::EgressGame::new(0);
        game.admit(&mut app, peer, Default::default(), &[], None)
            .unwrap();
        session.egress = Some(SessionEgress::Live);
        client.set_nodelay(true).unwrap();
        client
            .write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
            .unwrap();
        wait_until(|| session.io.input_has_ended());
        if let Scenario::LateInput { .. } = scenario {
            // These bytes must be in the socket, outside the reader's EndGame buffer.
            let ping = MoveCommand::Ping {
                tick: 500,
                delay: 0,
            }
            .encode();
            client.write_all(&[&ping[..], &ping[..2]].concat()).unwrap();
        }
        if !matches!(scenario, Scenario::LateInput { half_close: false } | Scenario::Rejoin) {
            client.shutdown(Shutdown::Write).unwrap();
        }

        let mut sessions = BTreeMap::from([(id, session)]);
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
        assert!(app.parts.is_none());
        assert!(game.members().is_empty());
        assert_eq!(stop.is_requested(), stopping);
        if stopping {
            shutdown_open_game(&mut sessions, &mut app).unwrap();
        }

        let mut drain = Drain::default();
        if matches!(scenario, Scenario::Rejoin) {
            // Complete the leave and keep sending open. The next admission pass must
            // find the seat free even though the old socket has yet to receive FIN.
            wait_until(|| {
                let session = sessions.get_mut(&id).unwrap();
                session.service(&mut app, &stop).unwrap();
                matches!(session.phase, Phase::Closing { cause: DepartureCause::Graceful, .. })
            });
            assert_eq!(
                retire_finished(&mut sessions, &mut app, &mut drain, &stop, &catalogue, true),
                [peer],
            );
            assert!(sessions.is_empty());
        } else {
            // Read only after the server drops its last handle to catch a late reset.
            wait_until(|| {
                sessions.get_mut(&id).unwrap().service(&mut app, &stop).unwrap();
                retire_finished(&mut sessions, &mut app, &mut drain, &stop, &catalogue, false);
                sessions.is_empty()
            });
        }
        assert!(drain.error.is_none());
        assert!(drain.survivors.is_empty());
        assert_eq!(app.finalized, [peer]);
        let mut observed = Vec::new();
        client
            .read_to_end(&mut observed)
            .expect("clean EOF after leave");
        if over_budget {
            assert_eq!(app.departures, [(peer, DepartureCause::LeaveIncomplete)]);
            assert!(observed.is_empty(), "a rejected leave leaked a prefix");
        } else {
            assert_eq!(app.departures, [(peer, DepartureCause::Graceful)]);
            assert_eq!(observed, leave_test_wire(compression, &groups));
        }
    });
}

#[test]
fn committed_open_leave_sends_every_save_part_when_advance_stops_the_host() {
    for compression in [Compression::Raw, Compression::Huffman] {
        open_leave(compression, Scenario::StopDuringAdvance);
    }
}

#[test]
fn open_leave_drains_a_late_ping_and_fragment_before_half_closed_eof() {
    for compression in [Compression::Raw, Compression::Huffman] {
        open_leave(compression, Scenario::LateInput { half_close: true });
    }
}

#[test]
fn open_leave_drain_is_bounded_with_the_sender_still_open() {
    open_leave(
        Compression::Huffman,
        Scenario::LateInput { half_close: false },
    );
}

#[test]
fn saved_open_leave_releases_the_seat_before_the_client_sends_fin() {
    open_leave(Compression::Huffman, Scenario::Rejoin);
}

#[test]
fn open_leave_rejects_an_oversized_terminal_without_a_partial_save() {
    open_leave(Compression::Raw, Scenario::OverBudget);
}

#[test]
fn d2r_open_leave_keeps_a_large_save_and_queued_tail_together() {
    open_leave(Compression::Huffman, Scenario::NativeSave);
}
