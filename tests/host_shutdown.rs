use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

use d2_server::{
    host::{self, StopHandle},
    session::{Application, ApplicationLoad, JoinTicket},
    transport::Compression,
};
use d2_gs::{d2gs::GameLogon, d2gs_compression::Codebook, d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}};

const TIMEOUT: Duration = Duration::from_secs(5);

struct TestApplication {
    loads: usize,
    saves: usize,
    fail_save: bool,
    load_barrier: Option<(Sender<()>, Receiver<()>)>,
    saving: Sender<()>,
    finish_save: Receiver<()>,
}

impl Application for TestApplication {
    fn game_flags(&self) -> s2c::GameFlags {
        s2c::GameFlags::default()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.loads += 1;
        if let Some((loading, finish_load)) = self.load_barrier.take() {
            loading.send(()).map_err(io::Error::other)?;
            finish_load
                .recv_timeout(TIMEOUT)
                .map_err(io::Error::other)?;
        }
        Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
            s2c::LoadComplete {},
        )]))
    }

    fn advance(&mut self, _: u32, commands: &[ClientMessage]) -> io::Result<Vec<ServerMessage>> {
        assert!(commands.is_empty());
        Ok(Vec::new())
    }

    fn save(&mut self) -> io::Result<()> {
        self.saves += 1;
        self.saving.send(()).map_err(io::Error::other)?;
        self.finish_save
            .recv_timeout(TIMEOUT)
            .map_err(io::Error::other)?;
        if self.fail_save {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "test save failed",
            ));
        }
        Ok(())
    }
}

#[test]
fn host_stop_sends_exact_attached_and_unadmitted_tails_after_the_save_barrier() {
    for compression in [Compression::Raw, Compression::Huffman] {
        exercise_stop(compression, false).unwrap();
    }
}

#[test]
fn host_stop_after_readiness_sends_framed_shutdown_without_loading_or_saving() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = StopHandle::default();
        let (saving, _save_started) = mpsc::channel();
        let (_finish, finish_save) = mpsc::channel();
        let app = TestApplication {
            loads: 0,
            saves: 0,
            fail_save: false,
            load_barrier: None,
            saving,
            finish_save,
        };
        let (server, finished) = start_host(listener, compression, stop.clone(), app);

        let mut ready = connect(address, compression);
        send_logon(&mut ready, compression);
        let mut unadmitted = connect(address, compression);
        assert_quiet(&mut ready);
        stop.request_stop();

        let framed_and_raw: &[u8] = match compression {
            Compression::Raw => &[0xb0, 0x06, 0xb0],
            Compression::Huffman => &[0x03, 0x20, 0x80, 0x02, 0x42, 0xb0],
        };
        expect_wire(&mut ready, framed_and_raw);
        assert_eq!(ready.read(&mut [0]).unwrap(), 0);
        expect_wire(&mut unadmitted, &[0xb0]);
        assert_eq!(unadmitted.read(&mut [0]).unwrap(), 0);
        let (result, loads, saves) = finished.recv_timeout(TIMEOUT).unwrap();
        server.join().unwrap();
        result.unwrap();
        assert_eq!((loads, saves), (0, 0));
    }
}

#[test]
fn a_failed_shutdown_save_still_allows_the_other_peer_to_close_orderly() {
    let error = exercise_stop(Compression::Huffman, true).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(error.to_string(), "test save failed");
}

#[test]
fn a_load_already_in_progress_is_saved_when_stop_discards_its_bootstrap() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = StopHandle::default();
    let (loading, load_started) = mpsc::channel();
    let (release_load, finish_load) = mpsc::channel();
    let (saving, save_started) = mpsc::channel();
    let (finish, finish_save) = mpsc::channel();
    let app = TestApplication {
        loads: 0,
        saves: 0,
        fail_save: false,
        load_barrier: Some((loading, finish_load)),
        saving,
        finish_save,
    };
    let (server, finished) = start_host(listener, Compression::Huffman, stop.clone(), app);

    let mut attached = connect(address, Compression::Huffman);
    send_join_act(&mut attached, Compression::Huffman);
    load_started
        .recv_timeout(TIMEOUT)
        .expect("host did not enter load");
    stop.request_stop();
    release_load.send(()).unwrap();

    // The first frame after the request is termination. LoadComplete was discarded.
    expect_wire(&mut attached, &[0x03, 0x20, 0x80]);
    save_started
        .recv_timeout(TIMEOUT)
        .expect("host did not enter final save");
    assert_quiet(&mut attached);
    finish.send(()).unwrap();
    expect_wire(&mut attached, &[0x02, 0x42, 0xb0]);
    assert_eq!(attached.read(&mut [0]).unwrap(), 0);

    let (result, loads, saves) = finished.recv_timeout(TIMEOUT).unwrap();
    server.join().unwrap();
    assert_eq!((loads, saves), (1, 1));
    result.unwrap();
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA with the installed legacy archives"]
fn the_native_exit_after_option_stops_a_host_with_no_session_limit() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA");
    let work = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-server"))
        .args(["serve-counter", "--data-dir"])
        .arg(data)
        .arg("--save")
        .arg(work.path().join("counter.save"))
        .args([
            "--profile",
            "TestShutdown",
            "--game-hash",
            "52526",
            "--game-token",
            "1",
            "--listen",
            "127.0.0.1:0",
            "--exit-after",
            "1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // The one-second timer starts after the listener is announced; installed-data
    // loading before that point has no deadline of its own.
    let stdout = child.stdout.take().unwrap();
    let (announced, listening) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.starts_with("listening on ") {
                let _ = announced.send(());
            }
        }
    });
    if listening.recv().is_err() {
        let exit = child.wait().unwrap();
        panic!("timer-driven host exited with {exit} before listening");
    }
    let deadline = Instant::now() + Duration::from_secs(1) + TIMEOUT;
    loop {
        if let Some(exit) = child.try_wait().unwrap() {
            assert!(exit.success(), "timer-driven host exited with {exit}");
            return;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("timer-driven host did not exit");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn exercise_stop(compression: Compression, fail_save: bool) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = StopHandle::default();
    let (saving, save_started) = mpsc::channel();
    let (finish, finish_save) = mpsc::channel();
    let app = TestApplication {
        loads: 0,
        saves: 0,
        fail_save,
        load_barrier: None,
        saving,
        finish_save,
    };
    let (server, finished) = start_host(listener, compression, stop.clone(), app);

    let mut attached = connect(address, compression);
    join(&mut attached, compression);
    let mut unadmitted = connect(address, compression);

    stop.request_stop();
    let notice: &[u8] = match compression {
        Compression::Raw => &[0xb0],
        Compression::Huffman => &[0x03, 0x20, 0x80],
    };
    expect_wire(&mut attached, notice);
    save_started
        .recv_timeout(TIMEOUT)
        .expect("host did not attempt its final save");
    assert_quiet(&mut attached);
    assert_quiet(&mut unadmitted);
    finish.send(()).unwrap();

    if !fail_save {
        let tail: &[u8] = match compression {
            Compression::Raw => &[0x06, 0xb0],
            Compression::Huffman => &[0x02, 0x42, 0xb0],
        };
        expect_wire(&mut attached, tail);
    }
    assert_eq!(attached.read(&mut [0]).unwrap(), 0);
    expect_wire(&mut unadmitted, &[0xb0]);
    assert_eq!(unadmitted.read(&mut [0]).unwrap(), 0);

    let (result, loads, saves) = finished.recv_timeout(TIMEOUT).expect("host did not finish");
    server.join().unwrap();
    assert_eq!((loads, saves), (1, 1));
    result
}

type HostResult = (io::Result<()>, usize, usize);

fn start_host(
    listener: TcpListener,
    compression: Compression,
    stop: StopHandle,
    mut app: TestApplication,
) -> (thread::JoinHandle<()>, Receiver<HostResult>) {
    let (done, finished) = mpsc::channel();
    let server = thread::spawn(move || {
        let logon = logon();
        let ticket =
            JoinTicket::new(logon.game_hash, logon.game_token, logon.character_name).unwrap();
        let result = host::serve_with_stop(listener, compression, &ticket, &mut app, None, &stop);
        done.send((result, app.loads, app.saves)).unwrap();
    });
    (server, finished)
}

fn logon() -> GameLogon<'static> {
    GameLogon {
        game_hash: 52_526,
        game_token: 1,
        character_class: 0,
        locale: 0,
        character_name: "TestShutdown",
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
    send_join_act(peer, compression);
    expect_packet(
        peer,
        compression,
        ServerMessage::LoadComplete(s2c::LoadComplete {}),
    );
}

fn send_join_act(peer: &mut TcpStream, compression: Compression) {
    send_logon(peer, compression);
    peer.write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
        .unwrap();
}

fn send_logon(peer: &mut TcpStream, compression: Compression) {
    peer.write_all(&logon().encode().unwrap()).unwrap();
    // GameFlags with zeroed fields, GameLoading, and LoadSuccessful share one frame.
    let expected: &[u8] = match compression {
        Compression::Raw => &[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02],
        Compression::Huffman => &[0x04, 0x7f, 0xf5, 0xc0],
    };
    expect_wire(peer, expected);
}

#[track_caller]
fn assert_quiet(peer: &mut TcpStream) {
    peer.set_nonblocking(true).unwrap();
    let result = peer.read(&mut [0]);
    peer.set_nonblocking(false).unwrap();
    assert!(
        matches!(result, Err(ref error) if error.kind() == io::ErrorKind::WouldBlock),
        "unexpected input during save: {result:?}"
    );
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
