//! A voluntary leave drains the save independently of the player's pending chat.

use super::*;
use crate::{egress::flush::FlushOutcome, multi_peer::queued_leave};
use d2_gs::{
    d2gs::{GameLogon, Session as Client},
    d2gs_messages::ClientMessage,
    movement::ServerMotion,
    open_game::{ReturnAssembler, return_parts},
};
use d2_save::{save_header::SaveHeader, save_sections::CharStat};
use std::{cell::Cell, sync::mpsc, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(10);
const NAMES: [&str; 2] = ["Alpha", "Bravo"];

fn peer(seat: usize) -> Peer {
    Peer { identity: SEAT_IDENTITIES[seat], connection: ConnectionId(seat as u64 + 1) }
}

fn text(index: usize) -> Vec<u8> {
    let mut message = format!("{index:03}").into_bytes();
    // Five-letter names give nodes of 256+256, 272 and 272+238 bytes.
    // The third has exactly two bytes left for the exit commands on a short leave.
    let length = match index {
        0 | 1 => 239,
        4 => 221,
        _ => 255,
    };
    message.resize(length, b'x');
    message
}

fn broadcast(seat: usize, index: usize) -> ServerMessage {
    ServerMessage::Chat(s2c::Chat {
        chat_type: 1, unit_type: 2, name_color: 1,
        name: NAMES[seat].as_bytes().to_vec(), message: text(index), ..Default::default()
    })
}

struct Backlog {
    requests: mpsc::Receiver<(usize, queued_leave::Request)>,
    next: Cell<Option<usize>>,
    first_flush: Cell<Option<FlushOutcome>>,
}

impl SessionEvents for Backlog {
    fn stage_frame(&self, world: &mut LiveWorld) {
        if let Ok((seat, request)) = self.requests.try_recv() {
            // Arm between input passes so the first active connection always gets the pause.
            let (send, receive) = mpsc::channel();
            send.send(request).unwrap();
            queued_leave::install(receive);
            self.next.set(Some(seat));
            return;
        }
        let Some(seat) = self.next.take() else { return };
        // EndGame was collected. Clear any residual room updates before staging the
        // broadcasts, with no ordinary dispatch between the chat handlers and leave.
        for player in seat..2 {
            while world
                .flush_with_game_type(peer(player), GameType::OpenHost, false, &mut |node| node.len())
                .sent != 0
            {}
        }
        let count = if seat == 0 { 133 } else { 5 };
        for index in 0..count {
            let command = ClientMessage::Chat(c2s::Chat {
                chat_type: 1, message: text(index), ..Default::default()
            });
            let sender = if seat == 0 { index % 2 } else { 1 };
            world.apply(peer(sender), &command.encode());
        }
        if seat == 0 {
            // Both players got the same broadcasts. Count the survivor's copy without
            // touching the leaver's queue or consuming any of its terminal output.
            let mut nodes = Vec::new();
            loop {
                let result = world.flush_with_game_type(
                    peer(1),
                    GameType::OpenHost,
                    false,
                    &mut |node| {
                        nodes.push(node.to_vec());
                        node.len()
                    },
                );
                if self.first_flush.get().is_none() {
                    self.first_flush.set(Some(result));
                }
                if result.sent == 0 {
                    break;
                }
            }
            assert_eq!(nodes.len(), 131);
            assert_eq!(nodes[0], [broadcast(0, 0).encode(), broadcast(1, 1).encode()].concat());
            assert_eq!(nodes[1], broadcast(0, 2).encode());
            assert_eq!(nodes[2], [broadcast(1, 3).encode(), broadcast(0, 4).encode()].concat());
            for (index, node) in (5..count).zip(&nodes[3..]) {
                assert_eq!(*node, broadcast(index % 2, index).encode());
            }
        }
    }
}

fn next(client: &mut Client) -> ServerMessage {
    let mut raw = Vec::new();
    client.next_world_frame(&mut raw).unwrap().expect("early EOF");
    ServerMessage::decode(&raw).unwrap()
}

fn join(address: SocketAddr, tables: &PreparedCharacterTables, name: &str) -> Client {
    let stat = |id, value| CharStat { id, param: 0, value };
    let stats = [stat(6, 50 << 8), stat(7, 50 << 8), stat(12, 1)];
    let save = tables.empty_save_with_stats(name, 0, true, &stats).unwrap();
    let logon = GameLogon {
        game_hash: 0, game_token: OPEN_GAME_ID, character_class: 0, locale: 0, character_name: name,
    };
    let mut client = Client::connect_open(address, &logon, &save, Duration::from_secs(120)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    while !matches!(next(&mut client), ServerMessage::LoadComplete(_)) {
        assert!(Instant::now() < deadline, "missing load complete for {name}");
    }
    client.set_read_timeout(TIMEOUT).unwrap();
    client
}

fn download(client: &mut Client, name: &str, checkpoint: bool) -> Vec<u8> {
    let deadline = Instant::now() + TIMEOUT;
    let mut assembler = ReturnAssembler::new();
    let mut parts = Vec::new();
    loop {
        assert!(Instant::now() < deadline, "missing save for {name}");
        let message = next(client);
        if let ServerMessage::SavePart(part) = message {
            let complete = assembler.push(&part).unwrap();
            parts.push(part);
            if let Some(save) = complete {
                assert_eq!(parts, return_parts(&save));
                assert_eq!(SaveHeader::parse(&save).unwrap().name, name.as_bytes());
                return save;
            }
        } else {
            // Only the survivor's paced checkpoint can interleave ordinary output.
            assert!(checkpoint || parts.is_empty(), "interrupted leave save: {message:?}");
            assert!(!matches!(message, ServerMessage::Chat(_) | ServerMessage::UnloadComplete(_)
                | ServerMessage::GameExitSuccessful(_) | ServerMessage::Motion(ServerMotion::Terminated)));
        }
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn voluntary_leave_sends_the_complete_save_then_termination_then_three_nodes() {
    let root = DataRoot::legacy(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let data = Arc::new(Preloaded::load(&root).unwrap());
    let loading = Loading::loaded(data.clone());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let session = Session {
        seats: 2,
        game_seed: Some(3),
        hosted: Some(HostedGame {
            name: b"Leave".to_vec(), difficulty: 0, expansion: true, hardcore: false,
            edition: 3, terror_zones: true, terror_creator: None,
        }),
    };
    let (arm, requests) = mpsc::channel();
    let stop = StopHandle::until_owner_panics();
    thread::scope(|scope| {
        let host = scope.spawn(move || {
            let events = Backlog { requests, next: Cell::new(None), first_flush: Cell::new(None) };
            let end = serve_session(&loading, listener, session, &stop, &|_| Ok(()), None, &events, None)?;
            Ok::<_, io::Error>((end, events.first_flush.get()))
        });
        let clients = NAMES.map(|name| join(address, data.tables.classic(), name));
        for (seat, mut client) in clients.into_iter().enumerate() {
            if seat == 1 {
                download(&mut client, NAMES[seat], true);
            }
            let (paused, ready) = mpsc::channel();
            let (collected, batch) = mpsc::channel();
            arm.send((seat, queued_leave::Request { paused, collected })).unwrap();
            ready.recv_timeout(TIMEOUT).unwrap();
            client.send_message(&ClientMessage::EndGame(c2s::EndGame {})).unwrap();
            assert!(batch.recv_timeout(TIMEOUT).unwrap().is_empty());

            let save = download(&mut client, NAMES[seat], false);
            let spec = UploadGameSpec {
                char_name: NAMES[seat], expansion: true, hardcore: false,
                difficulty: 0, ladder: false, is_bnet: false,
            };
            CharacterAdmission::from_network_save(&save, &spec, data.tables.classic()).unwrap().unwrap();
            assert_eq!(next(&mut client), ServerMessage::Motion(ServerMotion::Terminated));
            let senders = if seat == 0 { [0, 1, 0, 1, 0] } else { [1; 5] };
            for (index, sender) in senders.into_iter().enumerate() {
                assert_eq!(next(&mut client), broadcast(sender, index));
            }
            if seat == 1 {
                // Only three nodes this time. Both exit commands fit in the third.
                assert_eq!(next(&mut client), ServerMessage::UnloadComplete(s2c::UnloadComplete {}));
                assert_eq!(next(&mut client), ServerMessage::GameExitSuccessful(s2c::GameExitSuccessful {}));
            }
            assert!(client.next_world_event().unwrap().is_none(), "unexpected terminal suffix");
        }
        let (end, flush) = host.join().unwrap().unwrap();
        assert_eq!(end, SessionEnd::LastPlayerLeft);
        assert_eq!(flush, Some(FlushOutcome { sent: 3, save_file: true, ..Default::default() }));
    });
}
