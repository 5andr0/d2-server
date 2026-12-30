// SPDX-License-Identifier: AGPL-3.0-or-later
//! A joiner whose save cannot enter the world ends only their own session.

use super::*;
use crate::egress::frame::Client;

struct World {
    refusal: Option<AdmitError>,
    saved: Vec<Peer>,
    retired: Vec<Peer>,
}

impl MultiPeerApplication for World {
    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        unreachable!()
    }

    fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
        unreachable!()
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.saved.push(peer);
        Ok(())
    }

    fn retire(&mut self, peer: Peer) -> io::Result<()> {
        self.retired.push(peer);
        Ok(())
    }

    fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        Ok(Vec::new())
    }

    fn live_admit(
        &mut self,
        _: Peer,
        _: Client,
        _: &[ServerMessage],
        _: Option<usize>,
        _: &dyn Fn(&mut Client, &[ServerMessage], Option<usize>) -> io::Result<()>,
    ) -> Result<(), AdmitError> {
        self.refusal.take().map_or(Ok(()), Err)
    }
}

/// A second player's admission fails with `refusal`; whether the host was told to stop.
fn join_fails(refusal: AdmitError, saved: bool) -> bool {
    let stop = StopHandle::default();
    let catalogue = Catalogue::default();
    let started = || 0;
    thread::scope(|scope| {
        let mut game = egress_game::EgressGame::live(0);
        let mut app = World { refusal: None, saved: Vec::new(), retired: Vec::new() };
        let mut sessions = BTreeMap::new();
        let (mut host, _host_socket) = active_peer(scope, 1, &stop, &started, &catalogue);
        game.admit(&mut app, host.peer, Client::default(), &[], None).unwrap();
        host.egress = Some(SessionEgress::Live);
        sessions.insert(host.peer.connection, host);
        let (mut joiner, _joiner_socket) = active_peer(scope, 2, &stop, &started, &catalogue);
        joiner.egress =
            Some(SessionEgress::Admitting { client: Box::default(), bootstrap: Vec::new(), priming_at: None });
        let peer = joiner.peer;
        sessions.insert(peer.connection, joiner);

        app.refusal = Some(refusal);
        let (mut game, mut drain) = (Some(game), Drain::default());
        sync_egress_game(&mut game, 1, &mut sessions, &mut app, &mut drain, &stop);
        assert!(!sessions[&peer.connection].active());
        assert!(sessions[&ConnectionId(1)].active());
        assert_eq!(game.unwrap().members(), [ConnectionId(1)]);

        let stopped = stop.is_requested();
        wait_until(|| sessions[&peer.connection].io.handler.is_finished());
        retire_finished(&mut sessions, &mut app, &mut drain, &stop, &catalogue, true);
        assert_eq!(app.retired, [peer]);
        assert_eq!(app.saved, if saved { vec![peer] } else { Vec::new() });
        sessions.values_mut().for_each(|session| session.io.close());
        stopped
    })
}

#[test]
fn a_rejected_save_ends_only_its_session_and_is_never_written() {
    assert!(!join_fails(AdmitError::Rejected(io::Error::other("bad save")), false));
}

#[test]
fn a_failure_of_the_host_still_stops_it() {
    assert!(join_fails(AdmitError::Host(io::Error::other("no world")), true));
}
