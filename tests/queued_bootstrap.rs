use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    num::NonZeroUsize,
    thread,
    time::Duration,
};

use d2_server::{
    host::{self, StopHandle},
    multi_peer::{
        self, AuthorizedPeer, HostOptions, MultiPeerApplication, Peer, PeerIdentity, PeerInput,
        PeerReply,
    },
    session::{Application, ApplicationLoad, JoinTicket},
    transport::Compression,
};
use d2_gs::{d2gs::GameLogon, d2gs_compression::{Codebook, inflate_server_stream}, d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}, movement::{MoveCommand, ServerMotion}};

const TIMEOUT: Duration = Duration::from_secs(3);
const ALPHA: &str = "QueueAlpha";
const BETA: &str = "QueueBeta";
const GAME_HASH: u32 = 52_526;
const GAME_TOKEN: u16 = 1;
const ALPHA_ID: PeerIdentity = PeerIdentity(17);
const BETA_ID: PeerIdentity = PeerIdentity(23);

struct QueuedApp {
    pending: Option<Vec<ServerMessage>>,
    saves: usize,
}

impl Application for QueuedApp {
    fn game_flags(&self) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        Ok(ApplicationLoad::ReadyQueued(self.pending.take().unwrap()))
    }

    fn advance(&mut self, _: u32, _: &[ClientMessage]) -> io::Result<Vec<ServerMessage>> {
        Ok(Vec::new())
    }

    fn save(&mut self) -> io::Result<()> {
        self.saves += 1;
        Ok(())
    }
}

struct PairedApp {
    pending: Option<Vec<ServerMessage>>,
    saves: Vec<PeerIdentity>,
}

impl MultiPeerApplication for PairedApp {
    fn game_flags(&self, _: Peer) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        if peer.identity == ALPHA_ID {
            Ok(ApplicationLoad::ReadyQueued(self.pending.take().unwrap()))
        } else {
            Ok(ApplicationLoad::Ready(vec![load_complete()]))
        }
    }

    fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        Ok(Vec::new())
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.saves.push(peer.identity);
        Ok(())
    }
}

#[test]
fn single_bootstrap_packs_before_sending_in_raw_and_huffman() {
    for compression in [Compression::Raw, Compression::Huffman] {
        for (packets, groups) in cases() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let mut app = QueuedApp {
                    pending: Some(packets),
                    saves: 0,
                };
                host::serve(
                    listener,
                    compression,
                    &ticket(ALPHA),
                    &mut app,
                    NonZeroUsize::new(1),
                )
                .unwrap();
                app
            });
            let mut alpha = connect(address, compression, ALPHA);
            begin_join(&mut alpha);
            check_bootstrap(&mut alpha, compression, groups);
            let app = server.join().unwrap();
            assert!(app.pending.is_none());
            assert_eq!(app.saves, 1);
        }
    }
}

#[test]
fn paired_bootstrap_preserves_groups_and_keeps_the_sibling_alive_on_rejection() {
    for compression in [Compression::Raw, Compression::Huffman] {
        for (packets, groups) in cases() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let mut app = PairedApp {
                    pending: Some(packets),
                    saves: Vec::new(),
                };
                multi_peer::run_with_options(
                    listener,
                    compression,
                    &[
                        AuthorizedPeer {
                            identity: ALPHA_ID,
                            ticket: ticket(ALPHA),
                        },
                        AuthorizedPeer {
                            identity: BETA_ID,
                            ticket: ticket(BETA),
                        },
                    ],
                    &mut app,
                    &StopHandle::default(),
                    HostOptions {
                        session_limit: NonZeroUsize::new(2),
                        advertise: None,
                    },
                )
                .unwrap();
                app
            });
            let mut beta = connect(address, compression, BETA);
            begin_join(&mut beta);
            expect_groups(
                &mut beta,
                compression,
                &[load_complete().encode(), pong().encode()],
            );

            let mut alpha = connect(address, compression, ALPHA);
            begin_join(&mut alpha);
            check_bootstrap(&mut alpha, compression, groups);
            send(&mut beta, ping());
            expect_groups(&mut beta, compression, &[pong().encode()]);
            leave(&mut beta, compression);
            let app = server.join().unwrap();
            assert!(app.pending.is_none());
            assert_eq!(app.saves, [ALPHA_ID, BETA_ID]);
        }
    }
}

fn cases() -> impl Iterator<Item = (Vec<ServerMessage>, Option<Vec<Vec<u8>>>)> {
    let first = [chat(255, b'a'), chat(256, b'b')];
    let second = [
        ServerMessage::Cinematic(s2c::Cinematic { cinematic: 7 }),
        chat(255, b'c'),
        chat(255, b'd'),
    ];
    let third = [load_complete()];
    let groups = vec![encode(&first), encode(&second), encode(&third)];
    assert_eq!(
        groups.iter().map(Vec::len).collect::<Vec<_>>(),
        [511, 512, 1]
    );
    let mut oversize = [first.as_slice(), &second[..1]].concat();
    oversize.push(chat(513, b'e'));
    [
        ([first.as_slice(), &second, &third].concat(), Some(groups)),
        (Vec::new(), Some(Vec::new())),
        (oversize, None),
    ]
    .into_iter()
}

fn check_bootstrap(peer: &mut TcpStream, compression: Compression, expected: Option<Vec<Vec<u8>>>) {
    if let Some(mut groups) = expected {
        // The ping was pipelined with JoinAct and must follow the entire bootstrap.
        groups.push(pong().encode());
        expect_groups(peer, compression, &groups);
        leave(peer, compression);
    } else {
        expect_closed(peer);
    }
}

fn ticket(name: &str) -> JoinTicket {
    JoinTicket::new(GAME_HASH, GAME_TOKEN, name).unwrap()
}

fn connect(address: SocketAddr, compression: Compression, name: &str) -> TcpStream {
    let mut peer = TcpStream::connect_timeout(&address, TIMEOUT).unwrap();
    peer.set_read_timeout(Some(TIMEOUT)).unwrap();
    peer.set_write_timeout(Some(TIMEOUT)).unwrap();
    expect_wire(
        &mut peer,
        &[0xaf, u8::from(compression == Compression::Huffman)],
    );
    let logon = GameLogon {
        game_hash: GAME_HASH,
        game_token: GAME_TOKEN,
        character_class: 0,
        locale: 0,
        character_name: name,
    };
    peer.write_all(&logon.encode().unwrap()).unwrap();
    expect_groups(
        &mut peer,
        compression,
        &[vec![0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0x02]],
    );
    peer
}

fn begin_join(peer: &mut TcpStream) {
    let mut request = ClientMessage::JoinAct(c2s::JoinAct {}).encode();
    request.extend(ping().encode());
    peer.write_all(&request).unwrap();
}

fn ping() -> ClientMessage {
    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 })
}

fn pong() -> ServerMessage {
    ServerMessage::Motion(ServerMotion::Pong { module: 0 })
}

fn load_complete() -> ServerMessage {
    ServerMessage::LoadComplete(s2c::LoadComplete {})
}

fn chat(width: usize, byte: u8) -> ServerMessage {
    let packet = ServerMessage::Chat(s2c::Chat {
        message: vec![byte; width - 12],
        ..Default::default()
    });
    assert_eq!(packet.encode().len(), width);
    packet
}

fn encode(messages: &[ServerMessage]) -> Vec<u8> {
    messages.iter().flat_map(ServerMessage::encode).collect()
}

fn send(peer: &mut TcpStream, packet: ClientMessage) {
    peer.write_all(&packet.encode()).unwrap();
}

fn leave(peer: &mut TcpStream, compression: Compression) {
    send(peer, ClientMessage::EndGame(c2s::EndGame {}));
    expect_groups(peer, compression, &[vec![0xb0], vec![0x05, 0x06]]);
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
}

#[track_caller]
fn expect_closed(peer: &mut TcpStream) {
    let read = peer.read(&mut [0]);
    assert!(
        matches!(&read, Ok(0))
            || matches!(&read, Err(error) if matches!(
                error.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            )),
        "unexpected data or socket state: {read:?}"
    );
}

#[track_caller]
fn expect_groups(peer: &mut TcpStream, compression: Compression, groups: &[Vec<u8>]) {
    let decoded = groups.concat();
    if compression == Compression::Raw {
        expect_wire(peer, &decoded);
        return;
    }
    let codebook = Codebook::default();
    let frames: Vec<_> = groups
        .iter()
        .map(|group| codebook.deflate_frame(group).unwrap())
        .collect();
    let actual = expect_wire(peer, &frames.concat());
    let mut stream = vec![0xaf, 0x01];
    stream.extend(actual);
    let inflated = inflate_server_stream(&stream).unwrap().unwrap();
    assert_eq!(inflated.frames, groups.len());
    assert_eq!((inflated.dropped, inflated.rest), (0, 0));
    assert_eq!(&inflated.bytes[2..], decoded.as_slice());
    let mut offset = 2;
    for (origin, group) in inflated.origins.iter().skip(1).zip(groups) {
        assert_eq!(origin.0, offset);
        offset += group.len();
    }
}

#[track_caller]
fn expect_wire(peer: &mut TcpStream, expected: &[u8]) -> Vec<u8> {
    let mut actual = vec![0; expected.len()];
    peer.read_exact(&mut actual).unwrap();
    assert_eq!(actual, expected);
    actual
}
