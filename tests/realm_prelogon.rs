use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::Duration,
};

use d2_server::{
    host::StopHandle,
    session::{Application, ApplicationLoad, JoinTicket, run_realm_once},
};
use d2_gs::{d2gs::GameLogon, d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}};

// The later socket must receive its greeting before the first socket's 5 s admission expires.
const SOCKET_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq, Eq)]
enum Lifecycle {
    Claimed,
    Loaded,
    Saved,
}

struct ProbeApplication(mpsc::Sender<Lifecycle>);

impl Application for ProbeApplication {
    fn game_flags(&self) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.0.send(Lifecycle::Loaded).map_err(io::Error::other)?;
        Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
            s2c::LoadComplete {},
        )]))
    }

    fn advance(&mut self, _: u32, _: &[ClientMessage]) -> io::Result<Vec<ServerMessage>> {
        Ok(Vec::new())
    }

    fn save(&mut self) -> io::Result<()> {
        self.0.send(Lifecycle::Saved).map_err(io::Error::other)
    }
}

struct StopOnExit<'a>(&'a StopHandle);

impl Drop for StopOnExit<'_> {
    fn drop(&mut self) {
        self.0.request_stop();
    }
}

#[test]
fn vouch_admits_a_later_peer_while_the_first_peer_is_silent() {
    for pipeline_join_act in [false, true] {
        check_overtake(pipeline_join_act);
    }
}

fn check_overtake(pipeline_join_act: bool) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = StopHandle::default();
    let logon = GameLogon {
        game_hash: 0,
        game_token: 62,
        character_class: 1,
        locale: 0,
        character_name: "TestOvertake",
    };
    let ticket = JoinTicket::for_character(
        logon.game_hash,
        logon.game_token,
        logon.character_name,
        logon.character_class,
    )
    .unwrap();
    let (events, observed) = mpsc::channel();
    let (done, finished) = mpsc::channel();

    thread::scope(|scope| {
        let _stop_on_exit = StopOnExit(&stop);
        let server_stop = &stop;
        let server = scope.spawn(move || {
            let mut ticket = Some(ticket);
            let result = run_realm_once(&listener, server_stop, |request| {
                let ticket = ticket.take_if(|ticket| ticket.matches_realm_logon(request))?;
                events.send(Lifecycle::Claimed).unwrap();
                Some((ticket, Box::new(ProbeApplication(events.clone()))))
            });
            let _ = done.send(result);
        });

        let silent = connect(address);
        let mut peer = connect(address);
        silent.set_nonblocking(true).unwrap();
        let error = silent
            .peek(&mut [0])
            .expect_err("first socket must still be open and quiet after the second greeting");
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);

        let logon = logon.encode().unwrap();
        let join_act = ClientMessage::JoinAct(c2s::JoinAct {}).encode();
        if pipeline_join_act {
            peer.write_all(&[logon.as_slice(), join_act.as_slice()].concat())
                .unwrap();
        } else {
            peer.write_all(&logon).unwrap();
        }
        expect_packet(
            &mut peer,
            ServerMessage::GameFlags(s2c::GameFlags::default()),
        );
        expect_packet(&mut peer, ServerMessage::GameLoading(s2c::GameLoading {}));
        expect_packet(
            &mut peer,
            ServerMessage::LoadSuccessful(s2c::LoadSuccessful {}),
        );
        if !pipeline_join_act {
            peer.write_all(&join_act).unwrap();
        }
        expect_packet(&mut peer, ServerMessage::LoadComplete(s2c::LoadComplete {}));
        drop(peer);

        finished
            .recv_timeout(SOCKET_TIMEOUT)
            .expect("realm listener must finish after the admitted socket disconnects")
            .unwrap();
        server.join().unwrap();
        assert_eq!(
            observed.try_iter().collect::<Vec<_>>(),
            [Lifecycle::Claimed, Lifecycle::Loaded, Lifecycle::Saved],
        );
    });
}

#[test]
fn pre_logon_stop_broadcasts_to_each_greeted_peer() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = StopHandle::default();
    let (done, finished) = mpsc::channel();

    thread::scope(|scope| {
        let _stop_on_exit = StopOnExit(&stop);
        let server_stop = &stop;
        let server = scope.spawn(move || {
            let result = run_realm_once(&listener, server_stop, |_| {
                panic!("pre-logon stop must not claim an application")
            });
            let _ = done.send(result);
        });

        let peers = [connect(address), connect(address)];
        stop.request_stop();
        for mut peer in peers {
            let mut wire = Vec::new();
            peer.read_to_end(&mut wire).unwrap();
            assert_eq!(wire, [0xb0]);
        }
        finished
            .recv_timeout(SOCKET_TIMEOUT)
            .expect("realm listener must finish after draining its greeted sockets")
            .unwrap();
        server.join().unwrap();
    });
}

#[track_caller]
fn connect(address: SocketAddr) -> TcpStream {
    let mut peer = TcpStream::connect_timeout(&address, SOCKET_TIMEOUT).unwrap();
    peer.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    peer.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    expect_packet(
        &mut peer,
        ServerMessage::CompressionInfo(s2c::CompressionInfo {
            mode: 0,
            data: Vec::new(),
        }),
    );
    peer
}

#[track_caller]
fn expect_packet(peer: &mut TcpStream, expected: ServerMessage) {
    let mut bytes = vec![0; expected.encode().len()];
    peer.read_exact(&mut bytes)
        .unwrap_or_else(|error| panic!("reading {expected:?}: {error}"));
    assert_eq!(ServerMessage::decode(&bytes).unwrap(), expected);
}
