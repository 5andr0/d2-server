//! Native negotiation ends at the realm router. The game owns the character.

use super::d2r_tests::{PROFILE, connect, expect_bytes};
use super::*;
use crate::egress::{
    direct::SHUTDOWN_BROADCAST,
    flush::{self, GameType},
    frame::{Client, STATE_IN_GAME},
    queue::PacketQueue,
};
use d2_gs::{
    d2r::{self, ALL_CAPABILITIES, PROFILE_LEN, Profile, REQUIRED_CAPABILITIES},
    open_game,
};

const GAME: u16 = 42;

#[test]
fn shared_stash_realm_router_accepts_exact_profile() {
    let stop = StopHandle::default();
    stop.request_stop();
    for build in [93847, 95032] {
        let result = route_native_realm_logons(
            TcpListener::bind("127.0.0.1:0").unwrap(),
            Compression::Raw,
            None,
            1,
            &stop,
            Profile::new(build, d2r::STASH_CAPABILITIES),
            &mut |_| unreachable!(),
        );
        assert_eq!(result.is_ok(), build == 95032);
    }
}

#[test]
fn rejects_invalid_or_partial_listener_profiles_before_accept() {
    let stop = StopHandle::default();
    stop.request_stop();
    for profile in [
        Profile::new(0, ALL_CAPABILITIES),
        Profile {
            layout: 1,
            ..PROFILE
        },
        Profile {
            save_version: 0,
            ..PROFILE
        },
        Profile::new(PROFILE.build, REQUIRED_CAPABILITIES),
        Profile::new(PROFILE.build, ALL_CAPABILITIES & !d2r::CAP_MONSTER_STATUS),
        Profile::new(PROFILE.build, ALL_CAPABILITIES & !d2r::CAP_HIRELING_SPEEDS),
        Profile::new(PROFILE.build, ALL_CAPABILITIES | 0x20),
    ] {
        let error = route_native_realm_logons(
            TcpListener::bind("127.0.0.1:0").unwrap(),
            Compression::Raw,
            None,
            1,
            &stop,
            profile,
            &mut |_| unreachable!(),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}

#[test]
fn legacy_router_still_greets_immediately() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let stop = StopHandle::until_owner_panics();
    thread::scope(|scope| {
        let router = scope.spawn(|| {
            route_realm_logons(
                listener,
                Compression::Huffman,
                None,
                1,
                &stop,
                &mut |_| unreachable!(),
            )
        });
        let mut socket = connect(address);
        expect_bytes(&mut socket, &open_game::GREETING);
        stop.request_stop();
        expect_bytes(&mut socket, &SHUTDOWN_BROADCAST);
        router.join().unwrap().unwrap();
    });
}

#[test]
fn only_matching_selection_reaches_the_realm_catalogue() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let stop = StopHandle::until_owner_panics();
    let catalogue: Arc<RealmCatalogue> = Arc::new(|| {
        [
            Some(s2c::GameListEntry {
                game_name: b"Realm".to_vec(),
                client_count: 1,
                game_id: GAME,
            }),
            None,
        ]
    });
    let rows = realm_catalogue_messages(catalogue.as_ref());
    thread::scope(|scope| {
        let router = scope.spawn(|| {
            route_native_realm_logons(
                listener,
                Compression::Raw,
                Some(catalogue),
                1,
                &stop,
                PROFILE,
                &mut |_| unreachable!(),
            )
        });
        for other in [
            Profile::new(93847, ALL_CAPABILITIES),
            Profile::new(PROFILE.build, REQUIRED_CAPABILITIES),
        ] {
            let mut socket = connect(address);
            expect_bytes(&mut socket, &PROFILE.hello().unwrap());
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
        let mut socket = connect(address);
        d2r::negotiate_client(&mut socket, PROFILE).unwrap();
        expect_bytes(&mut socket, &open_game::GREETING_RAW);
        socket
            .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
            .unwrap();
        for row in rows.iter().flatten() {
            expect_bytes(&mut socket, &row.encode());
        }
        stop.request_stop();
        router.join().unwrap().unwrap();
    });
}

fn ticket() -> JoinTicket {
    JoinTicket::for_character(0, GAME, "Native", 7).unwrap()
}

fn event() -> Vec<u8> {
    d2r::Event::WarlockSkillSuccess {
        owner_id: 1,
        skill_id: 379,
        serial: 1,
        target_id: u32::MAX,
    }
    .encode()
    .unwrap()
}

#[derive(Default)]
struct Realm {
    queue: PacketQueue,
    loads: usize,
    saves: usize,
}

impl MultiPeerApplication for Realm {
    fn claim_realm(
        &mut self,
        _: ConnectionId,
        request: &JoinGame,
        available: &[PeerIdentity],
    ) -> io::Result<RealmClaim> {
        let ticket = ticket();
        assert!(ticket.matches_realm_logon(request));
        Ok(RealmClaim::Accepted(AuthorizedPeer {
            identity: available[0],
            ticket,
        }))
    }

    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
        self.loads += 1;
        Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
            s2c::LoadComplete {},
        )]))
    }

    fn egress_client(&mut self, _: Peer) -> Option<(Client, Option<usize>)> {
        Some((
            Client {
                guid: 1,
                class: 7,
                ..Client::default()
            },
            None,
        ))
    }

    fn owns_egress_game(&self) -> bool {
        true
    }

    fn live_admit(
        &mut self,
        _: Peer,
        mut client: Client,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
        queue_load: &dyn Fn(&mut Client, &[ServerMessage], Option<usize>) -> io::Result<()>,
    ) -> Result<(), AdmitError> {
        assert_eq!(client.class, 7);
        queue_load(&mut client, bootstrap, priming_at)?;
        client.queue_packet(&event());
        self.queue = client.queue;
        Ok(())
    }

    fn live_flush(
        &mut self,
        _: Peer,
        status: bool,
        send: &mut dyn FnMut(&[u8]) -> usize,
    ) -> flush::FlushOutcome {
        flush::flush_client(
            &mut self.queue,
            GameType::Closed,
            status,
            STATE_IN_GAME,
            &mut |_| {},
            send,
        )
    }

    fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        Ok(Vec::new())
    }

    fn save(&mut self, _: Peer) -> io::Result<()> {
        self.saves += 1;
        Ok(())
    }
}

fn with_routed_peer(script: impl FnOnce(&mut TcpStream, &StopHandle)) -> Realm {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let stop = StopHandle::until_owner_panics();
    let mut realm = Realm::default();
    let (send, receive) = mpsc::channel();
    thread::scope(|scope| {
        let router = scope.spawn(|| {
            route_native_realm_logons(
                listener,
                Compression::Raw,
                None,
                1,
                &stop,
                PROFILE,
                &mut |logon| {
                    assert_eq!(logon.game_id(), GAME);
                    send.send(logon).map_err(|error| error.0)
                },
            )
        });
        let game = scope.spawn(|| {
            run_realm_routed(
                receive,
                Compression::Raw,
                [PeerIdentity(1)],
                &mut realm,
                &stop,
            )
        });
        let mut socket = connect(address);
        d2r::negotiate_client(&mut socket, PROFILE).unwrap();
        expect_bytes(&mut socket, &open_game::GREETING_RAW);
        let mut request = open_game::join_request(0, 7, true, 0, b"Native");
        request.game_id = GAME;
        socket
            .write_all(&ClientMessage::JoinGame(request).encode())
            .unwrap();
        for message in ticket().readiness(s2c::GameFlags::default()) {
            expect_bytes(&mut socket, &message.encode());
        }
        script(&mut socket, &stop);
        stop.request_stop();
        router.join().unwrap().unwrap();
        game.join().unwrap().unwrap();
    });
    realm
}

#[test]
fn single_seat_joins_vouched_class_seven_and_flushes_native_events_without_save_parts() {
    let realm = with_routed_peer(|socket, stop| {
        socket
            .write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
            .unwrap();
        expect_bytes(
            socket,
            &ServerMessage::LoadComplete(s2c::LoadComplete {}).encode(),
        );
        expect_bytes(socket, &event());
        stop.request_stop();
        expect_bytes(socket, &terminated().encode());
        expect_bytes(socket, &exit_successful().encode());
        expect_bytes(socket, &SHUTDOWN_BROADCAST);
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    assert_eq!((realm.loads, realm.saves), (1, 1));
}

#[test]
fn client_save_upload_closes_before_load() {
    let realm = with_routed_peer(|socket, _| {
        let part = open_game::upload_parts_d2r(&[1, 2, 3]).unwrap().remove(0);
        socket
            .write_all(&ClientMessage::SaveUpload(part).encode())
            .unwrap();
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    assert_eq!((realm.loads, realm.saves), (0, 0));
}
