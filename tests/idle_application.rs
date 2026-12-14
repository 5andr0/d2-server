use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::Duration,
};

use d2_server::{
    session::{Application, ApplicationLoad, JoinTicket, SessionEnd, run_connection},
    transport::Compression,
};
use d2_gs::{d2gs::GameLogon, d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}};

const SOCKET_TIMEOUT: Duration = Duration::from_secs(5);
const REPORT_FRAME: u32 = 3;

#[derive(Default)]
struct IdleApplication {
    frame: u32,
    saves: usize,
}

impl Application for IdleApplication {
    fn game_flags(&self) -> s2c::GameFlags {
        s2c::GameFlags {
            expansion: 1,
            ..Default::default()
        }
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
            s2c::LoadComplete {},
        )]))
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        assert!(commands.is_empty(), "idle peer supplied commands");
        assert_eq!(frame, self.frame + 1);
        self.frame = frame;
        Ok(if frame == REPORT_FRAME {
            vec![frame_report(frame)]
        } else {
            Vec::new()
        })
    }

    fn save(&mut self) -> io::Result<()> {
        self.saves += 1;
        Ok(())
    }
}

#[test]
fn advances_an_idle_application_and_returns_on_disconnect() {
    let logon = GameLogon {
        game_hash: 52_522,
        game_token: 62,
        character_class: 0,
        locale: 0,
        character_name: "TestIdle",
    };
    let ticket = JoinTicket::new(logon.game_hash, logon.game_token, logon.character_name).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut peer =
        TcpStream::connect_timeout(&listener.local_addr().unwrap(), SOCKET_TIMEOUT).unwrap();
    peer.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    peer.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();

    let (done, result) = mpsc::channel();
    let server = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        let mut app = IdleApplication::default();
        let end = run_connection(socket, Compression::Raw, &ticket, &mut app);
        drop(listener);
        done.send((end, app)).unwrap();
    });

    expect_packet(
        &mut peer,
        ServerMessage::CompressionInfo(s2c::CompressionInfo {
            mode: 0,
            data: Vec::new(),
        }),
    );
    peer.write_all(&logon.encode().unwrap()).unwrap();
    expect_packet(
        &mut peer,
        ServerMessage::GameFlags(IdleApplication::default().game_flags()),
    );
    expect_packet(&mut peer, ServerMessage::GameLoading(s2c::GameLoading {}));
    expect_packet(
        &mut peer,
        ServerMessage::LoadSuccessful(s2c::LoadSuccessful {}),
    );
    peer.write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
        .unwrap();
    expect_packet(&mut peer, ServerMessage::LoadComplete(s2c::LoadComplete {}));
    expect_packet(&mut peer, frame_report(REPORT_FRAME));
    drop(peer);

    let (end, app) = result
        .recv_timeout(SOCKET_TIMEOUT)
        .expect("listener must return after the idle peer disconnects");
    server.join().unwrap();
    assert!(matches!(end.unwrap(), SessionEnd::Disconnected));
    assert_eq!(app.saves, 1);
}

fn frame_report(frame: u32) -> ServerMessage {
    ServerMessage::Chat(s2c::Chat {
        message: frame.to_string().into_bytes(),
        ..Default::default()
    })
}

#[track_caller]
fn expect_packet(peer: &mut TcpStream, expected: ServerMessage) {
    let mut bytes = vec![0; expected.encode().len()];
    peer.read_exact(&mut bytes)
        .unwrap_or_else(|error| panic!("reading {expected:?}: {error}"));
    assert_eq!(ServerMessage::decode(&bytes).unwrap(), expected);
}
