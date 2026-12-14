use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Shutdown, SocketAddr, TcpStream},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use d2_save::{save_header::{MAGIC, VERSION, checksum}, save_sections::{SKILL_COUNT, STATS_OFFSET, encode_stats}};
use d2_gs::{d2gs::GameLogon, d2gs_compression::{CLIENT_INFLATE_LIMIT, Codebook}, d2gs_messages::{ClientMessage, c2s}, skill_hotkeys::HOTKEY_SLOTS};

#[allow(dead_code)]
#[path = "support/authored_room.rs"]
mod authored_room;

const NAMES: [&str; 2] = ["FloorDelta", "FloorEcho"];
const TIMEOUT: Duration = Duration::from_secs(5);

fn classic_save(name: &str, rank: u8) -> Vec<u8> {
    let mut bytes = vec![0; STATS_OFFSET];
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
    bytes[20..20 + name.len()].copy_from_slice(name.as_bytes());
    bytes[0x2a] = SKILL_COUNT as u8;
    bytes[0x2b] = 1;
    // Unbound hotkeys keep the bootstrap small enough for a short Huffman header.
    for slot in bytes[0x38..0x38 + 4 * HOTKEY_SLOTS].chunks_exact_mut(4) {
        slot[..2].copy_from_slice(&u16::MAX.to_le_bytes());
    }
    bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
    bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
    for offset in [641, 665, 689] {
        bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
    }
    bytes[713..717].copy_from_slice(&[1, 0x77, 0x34, 0]);
    bytes.extend(encode_stats(&[], |_| None).unwrap());
    bytes.extend(b"if");
    let mut skills = [0; SKILL_COUNT];
    skills[4] = rank;
    bytes.extend(skills);
    bytes.extend(b"JM\0\0JM\0\0");
    let len = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    bytes
}

struct Host(Child);

impl Drop for Host {
    fn drop(&mut self) {
        if self.0.try_wait().unwrap().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn command(archives: &Path, paths: [&Path; 2], peer_x: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--data-dir"])
        .arg(archives)
        .arg("--save")
        .arg(paths[0])
        .arg("--peer-save")
        .arg(paths[1])
        .args([
            "--listen",
            "127.0.0.1:0",
            "--game-hash",
            "1256",
            "--game-token",
            "23",
            "--sessions",
            "2",
        ])
        .args([
            "--prepared-room",
            "seeded",
            "2",
            "0",
            "0",
            "5",
            "3",
            "17",
            "23",
            "93",
            "123",
            "128",
        ])
        .args(["--prepared-peer-entry", peer_x, "123"])
        .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
        .args(["--prepared-neighborhood", "generated-floor"]);
    command
}

impl Host {
    fn start(mut cmd: Command) -> (Self, SocketAddr) {
        // The client side keeps the host's above-normal priority (see counter_host Host::spawn).
        d2_server::frame_pacing::raise_priority();
        let mut host = Self(cmd.stdout(Stdio::piped()).spawn().unwrap());
        let stdout = host.0.stdout.take().unwrap();
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(address) = line.strip_prefix("listening on ") {
                    let _ = send.send(address.parse::<SocketAddr>().unwrap());
                }
            }
        });
        (host, receive.recv_timeout(Duration::from_secs(30)).unwrap())
    }

    fn finish(mut self) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                return;
            }
            assert!(
                Instant::now() < deadline,
                "host did not retire both sessions"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

struct Client {
    socket: TcpStream,
    book: Option<Codebook>,
}

impl Client {
    fn connect(address: SocketAddr, huffman: bool, name: &str) -> Self {
        let mut socket = TcpStream::connect_timeout(&address, TIMEOUT).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(TIMEOUT)).unwrap();
        let mut greeting = [0; 2];
        socket.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, [0xaf, u8::from(huffman)]);
        socket
            .write_all(
                &GameLogon {
                    game_hash: 1256,
                    game_token: 23,
                    character_class: 0,
                    locale: 0,
                    character_name: name,
                }
                .encode()
                .unwrap(),
            )
            .unwrap();
        let mut peer = Self {
            socket,
            book: huffman.then(Codebook::default),
        };
        peer.group(&[1, 0, 4, 0, 0, 0, 0, 0, 0, 2]);
        peer
    }

    #[track_caller]
    fn group(&mut self, expected: &[u8]) {
        if let Some(book) = &self.book {
            let mut size = [0];
            self.socket.read_exact(&mut size).unwrap();
            assert!((2..=0xef).contains(&size[0]));
            let mut payload = vec![0; usize::from(size[0]) - 1];
            self.socket.read_exact(&mut payload).unwrap();
            let bytes = book.inflate(&payload, CLIENT_INFLATE_LIMIT).unwrap();
            assert_eq!(bytes, expected);
            if expected == [4] {
                assert_eq!((size, payload.as_slice()), ([2], &[0x40][..]));
            }
        } else {
            let mut bytes = vec![0; expected.len()];
            self.socket.read_exact(&mut bytes).unwrap();
            assert_eq!(bytes, expected);
        }
    }

    fn bootstrap(&mut self, seat: usize) {
        // JoinAct is this socket's last application write.
        self.socket
            .write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
            .unwrap();
        let id = (seat + 1) as u8;
        let mut bytes = assignment(seat, 0, 0);
        bytes.extend([0xaa, 0, id, 0, 0, 0, 12, 105, 0x59, 0xf9, 0xff, 0x1f]);
        bytes.extend([0x76, 0, id, 0, 0, 0]);
        bytes.extend([0x94, 2, id, 0, 0, 0, 0, 0, 1, 5, 0, 3 + seat as u8]);
        bytes.extend([0x0b, 0, id, 0, 0, 0, 0x5f, 0, 0, 0, 0]);
        bytes.extend([3, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe]);
        bytes.extend([0x53, 3, 0, 0, 0, 61, 0, 0, 0, 1, 7, 17, 0, 23, 0, 1]);
        bytes.extend([0x15, 0, id, 0, 0, 0, [93, 103][seat], 0, 123, 0, 1]);
        self.group(&bytes);
        self.group(&[4]);
    }

    fn quiet(&mut self) {
        self.socket
            .set_read_timeout(Some(Duration::from_millis(160)))
            .unwrap();
        let error = self
            .socket
            .read(&mut [0])
            .expect_err("unexpected bytes or EOF");
        assert!(matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ));
        self.socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    }
}

fn assignment(seat: usize, x: u8, y: u8) -> Vec<u8> {
    let mut bytes = vec![0; 26];
    bytes[0] = 0x59;
    bytes[1] = (seat + 1) as u8;
    bytes[6..6 + NAMES[seat].len()].copy_from_slice(NAMES[seat].as_bytes());
    bytes[22] = x;
    bytes[24] = y;
    bytes
}

#[test]
fn generated_floor_serve_character_raw_and_huffman_grouped_idle_owners() {
    let archives = authored_room::authored_weighted_floor_archives(1);
    let saves = tempfile::tempdir().unwrap();
    let paths = ["first.d2s", "second.d2s"].map(|file| saves.path().join(file));
    let originals = [classic_save(NAMES[0], 3), classic_save(NAMES[1], 4)];
    for (path, image) in paths.iter().zip(&originals) {
        fs::write(path, image).unwrap();
    }
    let file_paths = paths.each_ref().map(|p| p.as_path());

    for huffman in [false, true] {
        let mut cmd = command(archives.path(), file_paths, "103");
        if huffman {
            cmd.arg("--huffman");
        }
        let (host, address) = Host::start(cmd);
        // Admit the other seat first on the second transport to catch ordinal routing.
        let first = usize::from(huffman);
        let second = 1 - first;
        let mut a = Client::connect(address, huffman, NAMES[first]);
        let mut b = Client::connect(address, huffman, NAMES[second]);
        a.bootstrap(first);
        b.quiet(); // Connected sibling has yet to ask for a player.
        b.bootstrap(second);
        a.group(&assignment(second, [93, 103][second], 123));
        b.group(&assignment(first, [93, 103][first], 123));
        a.quiet();
        b.quiet();
        b.socket.shutdown(Shutdown::Write).unwrap();
        a.group(&[0x0a, 0, (second + 1) as u8, 0, 0, 0]);
        a.socket.shutdown(Shutdown::Write).unwrap();
        host.finish();
        for (path, image) in paths.iter().zip(&originals) {
            assert_eq!(&fs::read(path).unwrap(), image);
        }
        assert_eq!(fs::read_dir(saves.path()).unwrap().count(), 2);
    }

    // Admission can stall before the child's --exit-after timer starts.
    // Files capture both streams without a pipe filling while the parent polls.
    let logs = tempfile::tempdir().unwrap();
    let stdout_path = logs.path().join("stdout");
    let stderr_path = logs.path().join("stderr");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut host = Host(
        command(archives.path(), file_paths, "102")
            .args(["--exit-after", "1"])
            .stdin(Stdio::null())
            .stdout(fs::File::create(&stdout_path).unwrap())
            .stderr(fs::File::create(&stderr_path).unwrap())
            .spawn()
            .unwrap(),
    );
    let status = loop {
        if let Some(status) = host.0.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            break None;
        }
        thread::sleep(Duration::from_millis(10));
    };
    drop(host); // Kill and reap a timed-out child before reading its diagnostics.
    let stdout = fs::read(stdout_path).unwrap();
    let stderr = fs::read(stderr_path).unwrap();
    let stdout = String::from_utf8_lossy(&stdout);
    let stderr = String::from_utf8_lossy(&stderr);
    let status = status.unwrap_or_else(|| {
        panic!("refusal timed out during startup; stdout={stdout:?} stderr={stderr:?}")
    });
    assert!(
        !status.success(),
        "{status} stdout={stdout:?} stderr={stderr:?}"
    );
    assert!(!stdout.contains("listening on "), "{stdout}");
    assert!(
        stderr.contains("entries must be marker centers"),
        "{status} stderr={stderr:?}"
    );
    for (path, image) in paths.iter().zip(&originals) {
        assert_eq!(&fs::read(path).unwrap(), image);
    }
    assert_eq!(fs::read_dir(saves.path()).unwrap().count(), 2);
}
