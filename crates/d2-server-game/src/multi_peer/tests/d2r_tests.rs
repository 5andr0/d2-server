//! Open-listener profile selection and save handoff across the real socket workers.

use super::*;
use d2_gs::{
    d2r::{self, ALL_CAPABILITIES, PROFILE_LEN, Profile, REQUIRED_CAPABILITIES},
    open_game::{self, D2R_UPLOAD_LIMIT, PART_MAX},
};
use std::net::{Shutdown, SocketAddr};

pub(super) const PROFILE: Profile = Profile::new(95032, ALL_CAPABILITIES);

#[derive(Default)]
struct Host {
    profile: Option<Profile>,
    claims: usize,
    transfer: crate::save_transfer::SaveTransfer,
    uploaded: Option<Vec<u8>>,
    loaded: bool,
}

fn ticket() -> JoinTicket {
    JoinTicket::new(0, 1, "Native").unwrap()
}

impl MultiPeerApplication for Host {
    fn open_d2r_profile(&self) -> Option<Profile> {
        self.profile
    }

    fn claim_open(
        &mut self,
        _: ConnectionId,
        logon: &OpenLogon,
        available: &[PeerIdentity],
    ) -> io::Result<OpenClaim> {
        assert!(matches!(logon, OpenLogon::Join(_)));
        self.claims += 1;
        Ok(OpenClaim::Accepted(AuthorizedPeer {
            identity: available[0],
            ticket: ticket(),
        }))
    }

    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn receive_d2r_upload(&mut self, _: Peer, save: &[u8]) -> io::Result<bool> {
        assert!(self.profile.is_some() && !self.transfer.completed() && !self.loaded);
        Ok(self.transfer.accumulate(save, save.len() as u32, 0).unwrap())
    }

    fn receive_save_upload(&mut self, _: Peer, part: &c2s::SaveUpload) -> io::Result<bool> {
        assert!(self.profile.is_none());
        Ok(crate::save_transfer::receive_uploaded_save(&mut self.transfer, part).is_ok())
    }

    fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
        assert!(self.transfer.completed() && !self.loaded);
        self.uploaded = Some(self.transfer.accumulated().unwrap().to_vec());
        self.transfer.delete_current();
        self.loaded = true;
        Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
            s2c::LoadComplete {},
        )]))
    }

    fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        Ok(Vec::new())
    }

    fn save(&mut self, _: Peer) -> io::Result<()> {
        Ok(())
    }

    fn stop_ends_open_game(&self) -> bool {
        true
    }

    fn shutdown_save_parts(&mut self, _: Peer) -> io::Result<Vec<s2c::SavePart>> {
        self.transfer.save_to_buffer_d2r(self.uploaded.as_ref().unwrap()).unwrap();
        let mut parts = Vec::new();
        self.transfer.drain(|part| {
            parts.push(part.clone());
            true
        });
        Ok(parts)
    }
}

fn exercise(
    profile: Option<Profile>,
    compression: Compression,
    script: impl FnOnce(SocketAddr, &StopHandle),
) -> Host {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let stop = StopHandle::until_owner_panics();
    let mut host = Host {
        profile,
        ..Host::default()
    };
    thread::scope(|scope| {
        let server =
            scope.spawn(|| run_open(listener, compression, [PeerIdentity(1)], &mut host, &stop));
        script(address, &stop);
        stop.request_stop();
        server.join().unwrap().unwrap();
    });
    host
}

pub(super) fn connect(address: SocketAddr) -> TcpStream {
    let socket = TcpStream::connect(address).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    socket.set_write_timeout(Some(TIMEOUT)).unwrap();
    socket
}

pub(super) fn expect_bytes(socket: &mut TcpStream, expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    socket.read_exact(&mut actual).unwrap();
    assert_eq!(actual, expected);
}

fn logon() -> Vec<u8> {
    ClientMessage::JoinGame(open_game::join_request(0, 1, true, 0, b"Native")).encode()
}

fn readiness() -> Vec<u8> {
    ticket()
        .readiness(s2c::GameFlags::default())
        .iter()
        .flat_map(ServerMessage::encode)
        .collect()
}

#[test]
fn mismatches_never_greet_and_an_unfinished_selection_does_not_block_probes_or_stop() {
    let host = exercise(Some(PROFILE), Compression::Huffman, |address, stop| {
        let hello = PROFILE.hello().unwrap();
        let mut stalled = connect(address);
        expect_bytes(&mut stalled, &hello);
        stalled
            .write_all(&PROFILE.select(&hello).unwrap()[..5])
            .unwrap();
        for other in [
            Profile::new(93847, ALL_CAPABILITIES),
            Profile::new(95032, REQUIRED_CAPABILITIES),
        ] {
            let mut socket = connect(address);
            expect_bytes(&mut socket, &hello);
            socket
                .write_all(&other.select(&other.hello().unwrap()).unwrap())
                .unwrap();
            let mut result = [0; PROFILE_LEN];
            socket.read_exact(&mut result).unwrap();
            assert_eq!(
                other.accepted(&result).unwrap_err().kind(),
                io::ErrorKind::ConnectionRefused
            );
            assert_eq!(socket.read(&mut [0]).unwrap(), 0);
        }

        let mut probe = connect(address);
        d2r::negotiate_client(&mut probe, PROFILE).unwrap();
        expect_bytes(&mut probe, &open_game::GREETING);
        probe
            .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
            .unwrap();
        let end = hosted_games(None, 0)[1].as_ref().unwrap().encode();
        expect_bytes(&mut probe, &leave_test_wire(Compression::Huffman, &[end]));
        drop(probe);
        stop.request_stop();
        assert_eq!(stalled.read(&mut [0]).unwrap(), 0);
    });
    assert_eq!(host.claims, 0);
}

#[test]
fn selection_uses_the_absolute_admission_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = connect(listener.local_addr().unwrap());
    let (socket, _) = listener.accept().unwrap();
    let hello = PROFILE.hello().unwrap();
    client
        .write_all(&PROFILE.select(&hello).unwrap()[..PROFILE_LEN - 1])
        .unwrap();
    let deadline = Instant::now() + Duration::from_millis(100);
    let error =
        negotiation::negotiate(&socket, PROFILE, &StopHandle::default(), deadline).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    expect_bytes(&mut client, &hello);
}

#[test]
fn pipelined_native_upload_and_join_act_cross_the_queue_and_return_on_stop() {
    let save: Vec<_> = (0..D2R_UPLOAD_LIMIT - 1).map(|i| (i % 251) as u8).collect();
    let host = exercise(Some(PROFILE), Compression::Raw, |address, stop| {
        let mut socket = connect(address);
        let hello = PROFILE.hello().unwrap();
        expect_bytes(&mut socket, &hello);
        let selection = PROFILE.select(&hello).unwrap();
        socket.write_all(&selection[..3]).unwrap();
        let mut burst = selection[3..].to_vec();
        // The empty mod handshake is part of this profile, even on an unmodded host.
        burst.extend(d2r::ModHandshake::default().encode().unwrap());
        burst.extend(logon());
        for part in open_game::upload_parts_d2r(&save).unwrap() {
            burst.extend(ClientMessage::SaveUpload(part).encode());
        }
        burst.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
        socket.write_all(&burst).unwrap();
        let mut result = [0; PROFILE_LEN];
        socket.read_exact(&mut result).unwrap();
        PROFILE.accepted(&result).unwrap();
        assert!(d2r::ModManifest::read_from(&mut socket).unwrap().mods.is_empty());
        assert!(d2r::ModReject::read_from(&mut socket).unwrap().accepted);
        expect_bytes(&mut socket, &open_game::GREETING_RAW);
        expect_bytes(&mut socket, &readiness());
        expect_bytes(
            &mut socket,
            &ServerMessage::LoadComplete(s2c::LoadComplete {}).encode(),
        );

        stop.request_stop();
        socket.shutdown(Shutdown::Write).unwrap();
        let mut expected = terminated().encode();
        for part in open_game::return_parts(&save) {
            expected.extend(ServerMessage::SavePart(part).encode());
        }
        expected.extend(exit_successful().encode());
        expect_bytes(&mut socket, &expected);
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    assert_eq!(host.claims, 1);
    assert!(host.loaded);
    assert_eq!(host.uploaded.unwrap(), save);
}

#[test]
fn upload_limits_and_native_final_part_are_checked_before_load() {
    for (profile, size, join) in [
        (None, open_game::UPLOAD_LIMIT, false),
        (Some(PROFILE), D2R_UPLOAD_LIMIT, false),
        // A multiple of 255 still requires its final empty part.
        (Some(PROFILE), PART_MAX as u32, true),
    ] {
        let host = exercise(profile, Compression::Raw, |address, _| {
            let mut socket = connect(address);
            if let Some(profile) = profile {
                d2r::negotiate_client(&mut socket, profile).unwrap();
            }
            expect_bytes(&mut socket, &open_game::GREETING_RAW);
            socket.write_all(&logon()).unwrap();
            expect_bytes(&mut socket, &readiness());
            let mut burst = ClientMessage::SaveUpload(c2s::SaveUpload {
                save_size: size,
                data: vec![0; PART_MAX],
                pad_trailer: 0,
            })
            .encode();
            if join {
                burst.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
            }
            socket.write_all(&burst).unwrap();
            assert_eq!(socket.read(&mut [0]).unwrap(), 0);
        });
        assert_eq!(host.claims, 1);
        assert!(!host.transfer.completed() && host.uploaded.is_none() && !host.loaded);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Failure {
    Periodic,
    Quest,
    MalformedQuest,
    Leave,
    Shutdown,
    EmptyShutdown,
    OversizedShutdown,
    Idle,
}

struct SaveFault {
    bad: Peer,
    good: Peer,
    failure: Failure,
    failed: bool,
    queued: Vec<Peer>,
}

impl MultiPeerApplication for SaveFault {
    fn game_flags(&self, _: Peer) -> s2c::GameFlags { unreachable!() }
    fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> { unreachable!() }
    fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> { Ok(Vec::new()) }
    fn save(&mut self, _: Peer) -> io::Result<()> { Ok(()) }

    fn live_admit(
        &mut self,
        _: Peer,
        _: crate::egress::frame::Client,
        _: &[ServerMessage],
        _: Option<usize>,
        _: &dyn Fn(&mut crate::egress::frame::Client, &[ServerMessage], Option<usize>) -> io::Result<()>,
    ) -> Result<(), AdmitError> {
        Ok(())
    }

    fn native_save_failed(&self, peer: Peer) -> bool {
        self.failed && peer == self.bad
    }

    fn native_save_queued(&mut self, peer: Peer, _: NativeSaveDelivery) {
        self.queued.push(peer);
    }

    fn save_periodic(&mut self, _: u32, peers: &[Peer]) -> io::Result<()> {
        assert_eq!(peers, [self.bad, self.good]);
        self.failed = self.failure == Failure::Periodic;
        Ok(())
    }

    fn take_save_file_drains(&mut self) -> io::Result<Vec<(Peer, Vec<s2c::SavePart>)>> {
        // A stale quest drain must not slip through after a later snapshot fails.
        let mut stale = open_game::return_parts(&[9; 300]);
        if self.failure == Failure::MalformedQuest {
            stale[1].save_size += 1;
        }
        self.failed |= self.failure == Failure::Quest;
        Ok(vec![(self.bad, stale), (self.good, open_game::return_parts(&[7; 300]))])
    }

    fn leave_save_parts(&mut self, peer: Peer) -> io::Result<Vec<s2c::SavePart>> {
        assert_eq!(peer, self.bad);
        Err(io::Error::other("cannot encode leave"))
    }

    fn shutdown_save_parts(&mut self, peer: Peer) -> io::Result<Vec<s2c::SavePart>> {
        if peer == self.good {
            return Ok(open_game::return_parts(&[5; 301]));
        }
        match self.failure {
            Failure::EmptyShutdown => Ok(Vec::new()),
            Failure::OversizedShutdown => {
                let mut parts = open_game::return_parts(&[8; 300]);
                parts[0].save_size = D2R_UPLOAD_LIMIT;
                Ok(parts)
            }
            Failure::Shutdown | Failure::Idle => Err(io::Error::other("cannot encode shutdown")),
            _ => panic!("a failed connection reached shutdown again"),
        }
    }
}

#[test]
fn native_save_failure_closes_only_the_affected_socket_without_a_success_tail() {
    for failure in [
        Failure::Periodic, Failure::Quest, Failure::MalformedQuest, Failure::Leave,
        Failure::Shutdown, Failure::EmptyShutdown, Failure::OversizedShutdown, Failure::Idle,
    ] {
        let stop = StopHandle::default();
        let clock = || 40;
        let catalogue = Catalogue { open_d2r_profile: Some(PROFILE), ..Catalogue::default() };
        thread::scope(|scope| {
            let (first, mut rejected) =
                active_peer_with_compression(scope, 1, &stop, &clock, &catalogue, Compression::Raw);
            let (second, mut survivor) =
                active_peer_with_compression(scope, 2, &stop, &clock, &catalogue, Compression::Raw);
            let (bad, good) = (first.peer, second.peer);
            let mut app = SaveFault { bad, good, failure, failed: false, queued: Vec::new() };
            let mut sessions = BTreeMap::from([(bad.connection, first), (good.connection, second)]);
            let mut game = egress_game::EgressGame::live(0);
            for session in sessions.values_mut() {
                game.admit(&mut app, session.peer, Default::default(), &[], None).unwrap();
                session.egress = Some(SessionEgress::Live);
            }
            if matches!(failure, Failure::Periodic | Failure::Quest | Failure::MalformedQuest) {
                advance_frame_with(
                    &mut sessions, &mut app, PERIODIC_SAVE_FRAMES, &clock, &stop,
                    &mut NormalDispatchGate::default(), Some((&mut game, PERIODIC_SAVE_FRAMES)),
                ).unwrap();
                assert!(!sessions[&bad.connection].active());
                assert!(sessions[&good.connection].active());
                for part in open_game::return_parts(&[7; 300]) {
                    expect_bytes(&mut survivor, &ServerMessage::SavePart(part).encode());
                }
                assert_eq!(app.queued, [good]);
                app.queued.clear();
            } else if failure == Failure::Leave {
                sessions.get_mut(&bad.connection).unwrap()
                    .leave_egress(&mut game, &mut app, LiveDeparture::Left, Vec::new()).unwrap();
                assert_eq!(game.members(), &[good.connection]);
                assert!(sessions[&good.connection].active());
            }
            if failure == Failure::Idle {
                let mut hosted = Some(HostedGame { activity: GameActivity::created(0, 100), frame: 0 });
                reap_idle_game(&mut hosted, &mut sessions, &mut app, 1_801_000).unwrap();
                assert!(hosted.is_none());
            } else {
                shutdown_open_game(&mut sessions, &mut app).unwrap();
            }
            assert!(!stop.is_requested());
            assert_eq!(app.queued, [good]);
            expect_bytes(&mut survivor, &terminated().encode());
            for part in open_game::return_parts(&[5; 301]) {
                expect_bytes(&mut survivor, &ServerMessage::SavePart(part).encode());
            }
            expect_bytes(&mut survivor, &exit_successful().encode());
            survivor.shutdown(Shutdown::Write).unwrap();
            let mut drain = Drain::default();
            wait_until(|| {
                for session in sessions.values_mut() {
                    session.service(&mut app, &stop).unwrap();
                }
                retire_finished(&mut sessions, &mut app, &mut drain, &stop, &catalogue, false);
                sessions.is_empty()
            });
            assert!(drain.error.is_none());
            assert_eq!(rejected.read(&mut [0]).unwrap(), 0, "failed save leaked a prefix or exit");
            assert_eq!(survivor.read(&mut [0]).unwrap(), 0);
        });
    }
}
