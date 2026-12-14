use std::{
    net::{Shutdown, TcpListener},
    sync::Mutex,
};

use super::*;

const GAME_ID: u16 = 0x4001;
const FAILED_JOIN: u32 = 0x1122_3344;
const ACCOUNT: &str = "LookupAccount";
const CHARACTER: CharacterFixture = CharacterFixture {
    name: "LookupHero",
    ..PRIMARY_CHARACTER
};
const LEVEL: u8 = 17;
const REVISION: &[u8] = b"37";

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn realm_executable_recovers_after_save_lookup_disconnect() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    // The fixture already matches the saved layout, with level zero because
    // the level stat is absent. Only the timestamp changes on leave, so the
    // store treats the snapshot as unchanged.
    let mut snapshot = CHARACTER.realm_save(LEVEL);
    snapshot[0x34..0x38].fill(0xff);
    let level = fixture_level(&snapshot);
    make_save_file_rules::apply_make_save_file_rules(
        &mut snapshot,
        make_save_file_rules::LiveHeader::normal(level),
    );
    finalize_character_save(&mut snapshot);
    let fixture = TcpListener::bind("127.0.0.1:0").unwrap();
    fixture.set_nonblocking(true).unwrap();
    let store = fixture.local_addr().unwrap();
    let transcript = Mutex::new(StoreTranscript::default());

    thread::scope(|scope| {
        let script = scope.spawn(|| serve_lookup_script(&fixture, &transcript, &snapshot));
        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-realm", "--data-dir"])
            .arg(data)
            .arg("--admission-probe")
            .args(["--listen", "127.0.0.1:0", "--store"])
            .arg(store.to_string())
            .args(["--gsid", "1", "--game-id"])
            .arg(GAME_ID.to_string())
            .args(["--write-saves", "--exit-on-input-end"])
            .stdin(Stdio::piped());
        let (server, address) = Host::spawn(command);
        assert_eq!(
            transcript.lock().unwrap().heartbeat,
            realm_heartbeat(address, 0, false)
        );

        let create = fixture_request(
            &transcript,
            0x20,
            FAILED_JOIN - 1,
            b"\0\x01\0\0Lookup\0\0\0",
        );
        assert_eq!(create.connection, 1);
        assert_realm_reply(&create.frame, 0x20, FAILED_JOIN - 1, 0, GAME_ID);

        let mut join = u32::from(GAME_ID).to_le_bytes().repeat(2);
        join.extend_from_slice(CHARACTER.name.as_bytes());
        join.push(0);
        join.extend_from_slice(ACCOUNT.as_bytes());
        join.extend_from_slice(b"\0\0");

        let refused = fixture_request(&transcript, 0x21, FAILED_JOIN, &join);
        assert_eq!(refused.connection, 2, "reply must use a fresh connection");
        assert_eq!(
            refused.frame,
            [
                0x10, 0, 0x21, 0, 0x44, 0x33, 0x22, 0x11, 1, 0, 0, 0, 1, 0x40, 0, 0
            ]
        );
        assert_eq!(
            decode_gs_control(&refused.frame, false, Dialect::Realmd).unwrap(),
            ControlPacket {
                packet_type: 0x21,
                seqno: FAILED_JOIN,
                body: GsControl::GameReply {
                    result: 1,
                    gameid: u32::from(GAME_ID),
                },
            }
        );
        // connect() reads and checks the raw AF 00 greeting.
        let mut refused_peer = connect(address, false);
        send_realm_logon(
            &mut refused_peer,
            0,
            GAME_ID,
            CHARACTER.class_id,
            CHARACTER.name,
        );
        assert_eq!(
            refused_peer.read(&mut [0]).unwrap(),
            0,
            "expected EOF before readiness"
        );
        {
            let trace = transcript.lock().unwrap();
            assert!(trace.events.is_empty());
            assert_eq!(trace.snapshot_reads, [1]);
        }

        let recovered = fixture_request(&transcript, 0x21, FAILED_JOIN + 1, &join);
        assert_eq!(recovered.connection, 2);
        assert_realm_reply(&recovered.frame, 0x21, FAILED_JOIN + 1, 0, GAME_ID);
        let mut peer = ready_realm_character(address, GAME_ID, CHARACTER);
        send_join_act(&mut peer);
        assert_character_bootstrap(&mut peer, CHARACTER, 1);
        expect_character_pong(&mut peer);
        leave_character(&mut peer);
        server.finish();
        script.join().unwrap();

        let member = RealmMember {
            character: CHARACTER,
            account: ACCOUNT,
            level: snapshot[0x2b],
        };
        let trace = transcript.lock().unwrap();
        assert_eq!(trace.snapshot_reads, [1, 2]);
        assert_eq!(trace.heartbeat, realm_heartbeat(address, 0, true));
        let game_id = u32::from(GAME_ID);
        let [open, enter, empty, leave, close] = trace.events.as_slice() else {
            panic!("expected only the recovered peer's membership and close events");
        };
        assert_membership_frame(open, 1, game_id, 0, 1, None);
        assert_membership_frame(enter, 2, game_id, 1, 1, Some(member));
        assert_membership_frame(empty, 3, game_id, 0, 0, None);
        assert_membership_frame(leave, 4, game_id, 2, 0, Some(member));
        assert_realm_close_frame(close, 5, game_id);
    });
}

#[derive(Default)]
struct StoreTranscript {
    pending: Option<Vec<u8>>,
    reply: Option<ControlReply>,
    heartbeat: Vec<u8>,
    events: Vec<Vec<u8>>,
    snapshot_reads: Vec<usize>,
}

struct ControlReply {
    connection: usize,
    key: Vec<u8>,
    frame: Vec<u8>,
}

fn fixture_request(
    trace: &Mutex<StoreTranscript>,
    kind: u16,
    sequence: u32,
    body: &[u8],
) -> ControlReply {
    let mut frame = u16::try_from(8 + body.len())
        .unwrap()
        .to_le_bytes()
        .to_vec();
    frame.extend_from_slice(&kind.to_le_bytes());
    frame.extend_from_slice(&sequence.to_le_bytes());
    frame.extend_from_slice(body);
    assert!(trace.lock().unwrap().pending.replace(frame).is_none());
    let reply = await_realm("scripted realm control reply", || {
        trace.lock().unwrap().reply.take()
    });
    assert_eq!(reply.key, format!("realmd:gsreply:{sequence:x}").as_bytes());
    reply
}

fn serve_lookup_script(listener: &TcpListener, trace: &Mutex<StoreTranscript>, snapshot: &[u8]) {
    let version = format!("realmd:charver:{ACCOUNT}/{}", CHARACTER.name);
    let save = format!("realmd:char:{ACCOUNT}:{}", CHARACTER.name);
    let mut registered = false;
    for (connection, timeout) in [(1, HOST_STARTUP_TIMEOUT), (2, SOCKET_TIMEOUT)] {
        let deadline = Instant::now() + timeout;
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("scripted realm store accept {connection}: {error}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        // RESP requests are arrays of bulk strings, which the existing reader handles.
        let mut peer = FixtureStore::from_stream(socket);
        while !peer.stream.fill_buf().unwrap().is_empty() {
            let StoreReply::Array(args) = peer.reply() else {
                panic!("expected a realm store command array");
            };
            let args: Vec<_> = args
                .iter()
                .map(|arg| match arg {
                    StoreReply::Bulk(Some(bytes)) => bytes.as_slice(),
                    _ => panic!("expected a realm store command argument"),
                })
                .collect();
            let mut trace = trace.lock().unwrap();
            let socket = peer.stream.get_mut();
            match args.as_slice() {
                [b"SET", b"realmd:gs:1", payload, b"PX", b"90000"] => {
                    trace.heartbeat = payload.to_vec();
                    socket.write_all(b"+OK\r\n")
                }
                [b"SADD", b"realmd:gs", b"1"] => {
                    let added = u8::from(!std::mem::replace(&mut registered, true));
                    write!(socket, ":{added}\r\n")
                }
                [b"LPOP", b"realmd:gsq:1"] => match trace.pending.take() {
                    Some(frame) => write_bulk(socket, &frame),
                    None => socket.write_all(b"$-1\r\n"),
                },
                [b"SET", key, frame, b"PX", b"30000"] if key.starts_with(b"realmd:gsreply:") => {
                    assert!(
                        trace
                            .reply
                            .replace(ControlReply {
                                connection,
                                key: key.to_vec(),
                                frame: frame.to_vec(),
                            })
                            .is_none()
                    );
                    socket.write_all(b"+OK\r\n")
                }
                [b"MGET", revision_key, save_key]
                    if *revision_key == version.as_bytes() && *save_key == save.as_bytes() =>
                {
                    trace.snapshot_reads.push(connection);
                    assert_eq!(trace.snapshot_reads.len(), connection);
                    socket.write_all(b"*2\r\n").unwrap();
                    write_bulk(socket, REVISION).unwrap();
                    write!(socket, "${}\r\n", snapshot.len()).unwrap();
                    if connection == 1 {
                        // End the transport during the declared save bulk body.
                        socket.shutdown(Shutdown::Write).unwrap();
                        break;
                    }
                    socket
                        .write_all(snapshot)
                        .and_then(|()| socket.write_all(b"\r\n"))
                }
                // One RPUSH carries the events of one publication in order.
                [b"RPUSH", b"realmd:gsev", events @ ..] if !events.is_empty() => {
                    trace
                        .events
                        .extend(events.iter().map(|event| event.to_vec()));
                    write!(socket, ":{}\r\n", trace.events.len())
                }
                [b"LTRIM", b"realmd:gsev", b"-4096", b"-1"] => socket.write_all(b"+OK\r\n"),
                [b"EXPIRE", b"realmd:gsev", b"3600"] => socket.write_all(b":1\r\n"),
                // In particular, fail if the write-enabled host tries to mutate the save.
                _ => panic!(
                    "unexpected command in save lookup script: {:?}",
                    args.first()
                ),
            }
            .unwrap();
        }
    }
}

fn write_bulk(socket: &mut TcpStream, data: &[u8]) -> io::Result<()> {
    write!(socket, "${}\r\n", data.len())?;
    socket.write_all(data)?;
    socket.write_all(b"\r\n")
}
