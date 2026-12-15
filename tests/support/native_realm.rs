//! A realm ticket loads the server's native save. Only the store carries state
//! between the two independent game processes.

#[path = "native_fixture.rs"]
mod fixture;
#[path = "native_realm/founder.rs"]
mod founder;
#[path = "native_realm/shared_stash.rs"]
mod shared_stash;

use super::*;
use d2_gs::d2r;
use d2_realm::control::encode_gs_control;
use d2_save::d2r::{D2rSave, game_version};

const NAME: &str = "RealmWarlock";
const WARLOCK: u8 = 7;
const GAME: u16 = 1;

fn start(path: &Path, store: SocketAddr, client: &mut FixtureStore) -> (Host, SocketAddr) {
    start_with_options(path, store, client, &[])
}

fn start_with_options(path: &Path, store: SocketAddr, client: &mut FixtureStore, options: &[&str]) -> (Host, SocketAddr) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--d2r", "--data-dir"]).arg(path)
        .args(["--listen", "127.0.0.1:0", "--store"]).arg(store.to_string())
        .args(["--gsid", "1", "--game-id", "1", "--game-count", "1", "--game-seed", "1"])
        .args(["--live-world", "--write-saves", "--exit-on-input-end"])
        .args(options)
        .stdin(Stdio::piped());
    let (host, address) = Host::spawn(command);
    let expected = realm_heartbeat(address, 0, false);
    await_realm("native game server registration", || {
        (client.get("realmd:gs:1")? == expected).then_some(())
    });
    (host, address)
}

fn grant(client: &mut FixtureStore, seqno: u32, account: &str) {
    create(client, seqno, None);
    offer(client, seqno + 1, NAME, account);
}

fn request(client: &mut FixtureStore, packet_type: u16, seqno: u32, body: GsControl) {
    let frame = encode_gs_control(&ControlPacket { packet_type, seqno, body });
    let reply = client.request_frame("realmd:gsq:1", seqno, &frame);
    assert_realm_reply(&reply, packet_type, seqno, 0, GAME);
}

fn create(client: &mut FixtureStore, seqno: u32, founder: Option<(&str, bool)>) {
    let mut items = vec![b"NativeRealm".to_vec(), Vec::new(), Vec::new()];
    if let Some((account, enabled)) = founder {
        let choice = if enabled { b'1' } else { b'0' };
        items.extend([NAME.as_bytes().to_vec(), account.as_bytes().to_vec(), vec![choice]]);
    }
    request(client, 0x20, seqno, GsControl::CreateGameReq {
        ladder: 0, expansion: 1, difficulty: 0, hardcore: 0,
        tail: Strings { items, terminated: true },
    });
}

fn offer(client: &mut FixtureStore, seqno: u32, name: &str, account: &str) {
    request(client, 0x21, seqno, GsControl::JoinGameReq {
        gameid: GAME.into(), token: GAME.into(),
        tail: Strings {
            items: vec![name.as_bytes().to_vec(), account.as_bytes().to_vec(), Vec::new()],
            terminated: true,
        },
    });
}

fn negotiated(address: SocketAddr, profile: d2r::Profile) -> Inbound<TcpStream> {
    connect_with_stream(address, false, |mut socket| {
        d2r::negotiate_client(&mut socket, profile).unwrap();
        socket
    })
}

fn reject_mismatches(address: SocketAddr, profile: d2r::Profile) {
    fixture::reject_profiles(profile, || {
        let socket = TcpStream::connect_timeout(&address, SOCKET_TIMEOUT).unwrap();
        socket.set_nodelay(true).unwrap();
        socket.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        socket
    });
    // None of these logons may consume the pending ticket.
    for (hash, token, class) in [(GAME_HASH, GAME, WARLOCK), (0, GAME + 1, WARLOCK), (0, GAME, 0)] {
        let mut peer = negotiated(address, profile);
        send_realm_logon(&mut peer, hash, token, class, NAME);
        match peer.read(&mut [0]) {
            Ok(0) => {}
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
            other => panic!("unexpected admission for {hash}/{token}/{class}: {other:?}"),
        }
    }
}

/// Native events can appear between ordinary frames, including the Warlock's roster.
fn next_message(peer: &mut Inbound<TcpStream>) -> ServerMessage {
    observe_message(peer, |zone| {
        assert!(!zone.enabled && zone.levels.is_empty(), "ordinary realm CREATE enabled a zone");
    })
}

fn observe_message(peer: &mut Inbound<TcpStream>, mut observe: impl FnMut(d2r::TerrorZone)) -> ServerMessage {
    loop {
        let mut first = [0];
        peer.read_exact(&mut first).unwrap();
        if matches!(
            first[0],
            d2r::TERROR_ZONE
                | d2r::WARLOCK_STATE
                | d2r::WARLOCK_SKILL_SUCCESS
                | d2r::MONSTER_STATUS
                | d2r::HIRELING_SPEEDS
                | d2r::DIFFICULTY_SCALING
                | d2r::MOD_MESSAGE
        ) {
            let mut frame = first.to_vec();
            while d2r::frame_len(&frame).unwrap().is_none() {
                let mut byte = [0];
                peer.read_exact(&mut byte).unwrap();
                frame.push(byte[0]);
            }
            if let d2r::Event::TerrorZone(zone) = d2r::Event::decode(&frame).unwrap() {
                observe(zone);
            }
            continue;
        }
        let message = receive(&mut first.as_slice().chain(peer));
        assert!(!matches!(message, ServerMessage::SavePart(_)), "realm save sent to client");
        return message;
    }
}

fn advance(peer: &mut Inbound<TcpStream>, what: &str, mut observe: impl FnMut(ServerMessage) -> bool) {
    for _ in 0..200 {
        peer.write_all(&MoveCommand::Ping { tick: 100, delay: 0 }.encode()).unwrap();
        let mut done = false;
        loop {
            let message = next_message(peer);
            if matches!(message, ServerMessage::Motion(ServerMotion::Pong { .. })) {
                break;
            }
            done |= observe(message);
        }
        if done {
            return;
        }
    }
    panic!("did not observe {what}");
}

fn play(mut peer: Inbound<TcpStream>, spent: u8) {
    send_realm_logon(&mut peer, 0, GAME, WARLOCK, NAME);
    expect_realm_ready(&mut peer);
    send_join_act(&mut peer);
    let (mut ready, mut assigned, mut town) = (false, false, false);
    advance(&mut peer, "Warlock in the Rogue Encampment", |message| {
        match message {
            ServerMessage::LoadComplete(_) => ready = true,
            ServerMessage::CreatePlayer(p) => {
                assert_eq!(p.class_id, WARLOCK);
                assert_eq!(p.name.split(|&b| b == 0).next().unwrap(), NAME.as_bytes());
                assigned = true;
            }
            ServerMessage::LoadAct(a) => town = a.act == 0 && a.town_area == 1,
            _ => {}
        }
        ready && assigned && town
    });

    peer.write_all(&ClientMessage::StatPoint(c2s::StatPoint { stat: 0 }).encode()).unwrap();
    let (mut strength, mut points) = (false, false);
    advance(&mut peer, "strength and remaining stat points", |message| {
        if let ServerMessage::StatByte(s) = message {
            strength |= (s.stat, s.value) == (0, 20 + spent);
            points |= (s.stat, s.value) == (4, 5 - spent);
        }
        strength && points
    });
    peer.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode()).unwrap();
    let deadline = Instant::now() + SOCKET_TIMEOUT;
    while !matches!(next_message(&mut peer), ServerMessage::UnloadComplete(_)) {
        assert!(Instant::now() < deadline, "realm did not complete the leave");
    }
    assert!(matches!(next_message(&mut peer), ServerMessage::GameExitSuccessful(_)));
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_realm_warlock_store_save_and_rejoin() {
    for path in fixture::native_paths() {
        let mut client = FixtureStore::start();
        let store = client.address();
        let (profile, native) = fixture::native_tables(&path);
        assert_eq!((d2r::PROTOCOL_VERSION, profile.save_version), (1, 105));
        let tables = native.save_tables();
        let original = fixture::initialized_character(NAME, WARLOCK);
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u32 ^ std::process::id();
        let account = format!("nat{nonce:08x}");
        let key = format!("realmd:char:{account}:{NAME}");
        let version = format!("realmd:charver:{account}/{NAME}");
        let initial = original.encode_native(tables).unwrap();
        client.seed(&key, &initial);
        client.seed(&version, b"37");

        for spent in 1..=2_u8 {
            let (mut host, address) = start(&path, store, &mut client);
            grant(&mut client, (nonce & 0xffff_fff0) + 2 * u32::from(spent), &account);
            if spent == 1 {
                reject_mismatches(address, profile);
                assert_store_snapshot(&mut client, &key, &initial, &version, Some(b"37"));
            }
            play(negotiated(address, profile), spent);
            let revision = (37 + spent).to_string();
            let bytes = await_realm("native save on departure", || {
                if client.get(&version)? == revision.as_bytes() {
                    client.get(&key)
                } else {
                    None
                }
            });
            drop(host.child.stdin.take());
            host.finish();

            assert_store_snapshot(&mut client, &key, &bytes, &version, Some(revision.as_bytes()));
            let save = D2rSave::parse_native(&bytes, tables).unwrap();
            assert_eq!((save.version(), save.game_version()), (105, game_version::WARLOCK));
            assert_eq!(save.name(), NAME);
            assert_eq!((save.class(), save.level()), (WARLOCK, 2));
            let stat = |id| save.stats.stats.iter().find(|r| r.id == id && r.param == Some(0)).unwrap().value.unwrap();
            assert_eq!((stat(0), stat(4)), (20 + u64::from(spent), 5 - u64::from(spent)));
            assert_eq!(save.skills.ranks, original.skills.ranks);
            assert_eq!(save.items.tail, original.items.tail);
            assert_eq!(save.items.trailing, original.items.trailing);
            assert_eq!(save.encode_native(tables).unwrap(), bytes);
        }
    }
}
