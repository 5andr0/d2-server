use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    num::NonZeroUsize,
    sync::mpsc,
    thread,
    time::Duration,
};

use d2_server::{
    host,
    session::{Application, ApplicationLoad, JoinTicket},
    transport::Compression,
};
use d2_gs::{d2gs::GameLogon, d2gs_compression::Codebook, d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}};

const TIMEOUT: Duration = Duration::from_secs(3);
const GAME_NAME: &[u8] = b"arena1";
const GAME_TOKEN: u16 = 1;

#[derive(Default)]
struct TestApplication {
    loads: usize,
    saves: usize,
    commands: usize,
}

impl Application for TestApplication {
    fn game_flags(&self) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.loads += 1;
        assert_eq!(self.loads, self.saves + 1, "app sessions overlapped");
        Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
            s2c::LoadComplete {},
        )]))
    }

    fn advance(&mut self, _: u32, commands: &[ClientMessage]) -> io::Result<Vec<ServerMessage>> {
        let replies = commands
            .iter()
            .map(|command| {
                let ClientMessage::Chat(chat) = command else {
                    panic!("unexpected application command {command:?}");
                };
                self.commands += 1;
                chat_reply(&chat.message)
            })
            .collect();
        Ok(replies)
    }

    fn save(&mut self) -> io::Result<()> {
        self.saves += 1;
        Ok(())
    }
}

#[test]
fn an_unadmitted_peer_sees_the_active_session_without_loading_the_app() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let app = with_host(compression, |address| {
            let mut active = connect(address, compression);
            join(&mut active, compression);

            let mut query = connect(address, compression);
            check_catalogue(&mut query, compression, 1);
            send(
                &mut active,
                ClientMessage::Chat(c2s::Chat {
                    message: b"active tick".to_vec(),
                    ..Default::default()
                }),
            );
            expect_packet(&mut active, compression, chat_reply(b"active tick"));
            leave(&mut active, compression);

            check_catalogue(&mut query, compression, 0);
        });
        assert_eq!((app.loads, app.saves, app.commands), (1, 1, 1));
    }
}

#[test]
fn a_pipelined_join_act_is_delivered_after_the_app_slot_is_free() {
    let compression = Compression::Huffman;
    let app = with_host(compression, |address| {
        let mut active = connect(address, compression);
        join(&mut active, compression);

        let mut waiting = connect(address, compression);
        check_catalogue(&mut waiting, compression, 1);
        let mut buffered = logon().encode().unwrap().to_vec();
        buffered.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
        waiting.write_all(&buffered).unwrap();

        leave(&mut active, compression);
        expect_ready(&mut waiting, compression);
        expect_packet(
            &mut waiting,
            compression,
            ServerMessage::LoadComplete(s2c::LoadComplete {}),
        );
        leave(&mut waiting, compression);
    });
    assert_eq!((app.loads, app.saves, app.commands), (2, 2, 0));
}

fn with_host(compression: Compression, exercise: impl FnOnce(SocketAddr)) -> TestApplication {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let (done, finished) = mpsc::channel();
    let server = thread::spawn(move || {
        let request = logon();
        let ticket = JoinTicket::new(
            request.game_hash,
            request.game_token,
            request.character_name,
        )
        .unwrap()
        .with_game_name(GAME_NAME)
        .unwrap();
        let mut app = TestApplication::default();
        let result = host::serve(
            listener,
            compression,
            &ticket,
            &mut app,
            NonZeroUsize::new(2),
        );
        done.send(result.map(|()| app)).unwrap();
    });
    exercise(address);
    let app = finished
        .recv_timeout(TIMEOUT)
        .expect("host did not finish after two accepted sockets")
        .unwrap();
    server.join().unwrap();
    app
}

fn logon() -> GameLogon<'static> {
    GameLogon {
        game_hash: 52_526,
        game_token: GAME_TOKEN,
        character_class: 0,
        locale: 0,
        character_name: "TestCatalogue",
    }
}

fn connect(address: SocketAddr, compression: Compression) -> TcpStream {
    let mut peer = TcpStream::connect_timeout(&address, TIMEOUT).unwrap();
    peer.set_read_timeout(Some(TIMEOUT)).unwrap();
    peer.set_write_timeout(Some(TIMEOUT)).unwrap();
    expect_wire(
        &mut peer,
        &[0xaf, u8::from(compression == Compression::Huffman)],
    );
    peer
}

fn join(peer: &mut TcpStream, compression: Compression) {
    peer.write_all(&logon().encode().unwrap()).unwrap();
    expect_ready(peer, compression);
    send(peer, ClientMessage::JoinAct(c2s::JoinAct {}));
    expect_packet(
        peer,
        compression,
        ServerMessage::LoadComplete(s2c::LoadComplete {}),
    );
}

fn expect_ready(peer: &mut TcpStream, compression: Compression) {
    // GameFlags with zeroed fields, GameLoading, and LoadSuccessful share one frame.
    let expected: &[u8] = match compression {
        Compression::Raw => &[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02],
        Compression::Huffman => &[0x04, 0x7f, 0xf5, 0xc0],
    };
    expect_wire(peer, expected);
}

fn leave(peer: &mut TcpStream, compression: Compression) {
    send(peer, ClientMessage::EndGame(c2s::EndGame {}));
    let expected: &[u8] = match compression {
        Compression::Raw => &[0xb0, 0x05, 0x06],
        Compression::Huffman => &[0x03, 0x20, 0x80, 0x03, 0x61, 0x08],
    };
    let mut observed = vec![0; expected.len()];
    peer.read_exact(&mut observed).unwrap();
    assert_eq!(observed.as_slice(), expected);
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
}

fn check_catalogue(peer: &mut TcpStream, compression: Compression, client_count: u16) {
    send(peer, ClientMessage::JoinList(c2s::JoinList {}));
    let mut name = vec![0; 48];
    name[..GAME_NAME.len()].copy_from_slice(GAME_NAME);
    for entry in [
        s2c::GameListEntry {
            game_name: name,
            client_count,
            game_id: GAME_TOKEN,
        },
        s2c::GameListEntry {
            game_name: vec![0; 48],
            client_count: 0,
            game_id: u16::MAX,
        },
    ] {
        expect_packet(peer, compression, ServerMessage::GameListEntry(entry));
    }
}

fn chat_reply(message: &[u8]) -> ServerMessage {
    ServerMessage::Chat(s2c::Chat {
        message: message.to_vec(),
        ..Default::default()
    })
}

fn send(peer: &mut TcpStream, packet: ClientMessage) {
    peer.write_all(&packet.encode()).unwrap();
}

#[track_caller]
fn expect_packet(peer: &mut TcpStream, compression: Compression, packet: ServerMessage) {
    let payload = packet.encode();
    let wire = match compression {
        Compression::Raw => payload,
        Compression::Huffman => Codebook::default().deflate_frame(&payload).unwrap(),
    };
    expect_wire(peer, &wire);
}

#[track_caller]
fn expect_wire(peer: &mut TcpStream, expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    peer.read_exact(&mut actual).unwrap();
    assert_eq!(actual, expected);
}
