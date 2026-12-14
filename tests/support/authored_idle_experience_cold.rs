use super::*;
use authored_idle_experience as idle;

const FRAMES: u32 = 3;
const COLD_CONFIGURED_TOTAL: u32 = i32::MAX as u32;
const CHARACTER: CharacterFixture = CharacterFixture {
    name: "ColdIdleExp",
    class_id: 0,
    strength: None,
    ranks: &[(4, 3)],
};
const PLACEMENT: [u8; 39] = [
    0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, // Act I, town 1.
    0x53, 3, 0, 0, 0, 61, 0, 0, 0, 1, // Timer.
    0x07, 19, 0, 29, 0, 1, // Singleton room.
    0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1, // Owner placement.
];
const PONG: [u8; 33] = {
    let mut bytes = [0; 33];
    bytes[0] = 0x8f;
    bytes
};
const HUFFMAN_PONG: &[u8] = &[0x07, 0x1f, 0x7f, 0xff, 0xff, 0xff, 0xc0];
const HUFFMAN_LEAVE_TAIL: &[u8] = &[0x03, 0x61, 0x08];

struct BootstrapStream {
    socket: TcpStream,
    reads_paused: bool,
}

impl Read for BootstrapStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Stop Inbound at the placement block so the fresh blocks below can
        // be compared byte for byte, including their Huffman length prefix.
        if self.reads_paused {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let len = buf.len().min(1);
        self.socket.read(&mut buf[..len])
    }
}

fn command(
    data: &Path,
    input: &Path,
    output: &Path,
    huffman: bool,
    total: u32,
    sessions: usize,
) -> Command {
    let mut command = Host::character_command(data, input, huffman, sessions);
    command
        .args([
            "--prepared-room",
            "4",
            "0",
            "0",
            "1",
            "1",
            "19",
            "29",
            "99",
            "145",
            "128",
        ])
        .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
        .args(["--prepared-neighborhood", "single-room"])
        .arg("--prepared-idle-experience")
        .arg(FRAMES.to_string())
        .arg(total.to_string())
        .arg("--save-out")
        .arg(output)
        .arg("--exit-on-input-end")
        .stdin(Stdio::piped());
    command
}

fn join(address: SocketAddr, huffman: bool) -> TcpStream {
    let mut peer = connect_with_stream(address, huffman, |socket| BootstrapStream {
        socket,
        reads_paused: false,
    });
    send_character_logon(
        &mut peer.get_mut().socket,
        CHARACTER.name,
        CHARACTER.class_id,
    );
    expect_saved_character_ready(&mut peer, false);
    send_join_act(&mut peer.get_mut().socket);

    let bootstrap = peer.frames();
    assert_character_bootstrap_with_portal_flags(&mut peer, CHARACTER, 1, &[], 0);
    let mut placement = [0; PLACEMENT.len()];
    peer.read_exact(&mut placement).unwrap();
    assert_eq!(placement, PLACEMENT);
    let egress = finish_load_block(&mut peer, bootstrap, huffman);
    assert_eq!(peer.dropped_frames(), 0);

    // While the underlying reads are paused, any decoded byte would have
    // come from the already-consumed bootstrap block.
    peer.get_mut().reads_paused = true;
    let extra = peer.read(&mut [0]);
    assert_eq!(
        extra.expect_err("extra data in placement block").kind(),
        io::ErrorKind::WouldBlock
    );

    let mut wire = peer.into_inner().socket;
    if !egress {
        idle::LOAD_COMPLETE.expect(&mut wire, huffman);
    }
    wire
}

#[track_caller]
fn expect_wire(wire: &mut TcpStream, expected: &[u8], context: &str) {
    let mut actual = vec![0; expected.len()];
    wire.read_exact(&mut actual)
        .unwrap_or_else(|error| panic!("{context}: {error}"));
    assert_eq!(actual, expected, "{context}");
}

fn fence_owner(wire: &mut TcpStream, huffman: bool) {
    // Scalar Pongs are written on accepted dispatches before owner output.
    // Send each ping after consuming the prior block. One extra dispatch
    // fences the owner work through the full configured grant deadline.
    let pong = if huffman { HUFFMAN_PONG } else { &PONG };
    for frame in 1..=FRAMES + 1 {
        wire.write_all(&ADMISSION_PING).unwrap();
        expect_wire(wire, pong, &format!("owner frame fence {frame}"));
    }
}

fn leave(wire: &mut TcpStream, huffman: bool) {
    wire.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
        .unwrap();
    idle::TERMINATED.expect(wire, huffman);
    let tail: &[u8] = if huffman {
        HUFFMAN_LEAVE_TAIL
    } else {
        &[0x05, 0x06]
    };
    expect_wire(wire, tail, "graceful unload and exit");
    assert_eq!(wire.read(&mut [0]).unwrap(), 0, "data after graceful exit");
}

fn finish_left(host: Host, sessions: usize) {
    let lines = host.finish_with_output();
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.as_str() == "session ended: Left")
            .count(),
        sessions
    );
}

#[test]
fn scalar_character_executable_hydrates_cold_idle_experience_once() {
    let data = authored_room::authored_character_archives();
    authored_room::write_archive(
        data.path().join("d2exp.mpq"),
        &[(r"data\global\excel\itemstatcost.txt", idle::STAT_COST)],
    );
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.d2s");
    let earned = directory.path().join("earned.d2s");
    let cold_output = directory.path().join("cold-output.d2s");
    let original = idle::with_zero_experience(CHARACTER.realm_save(1));
    fs::write(&source, &original).unwrap();

    let (writer, address) = Host::spawn(command(
        data.path(),
        &source,
        &earned,
        false,
        idle::TOTAL,
        2,
    ));
    let mut wire = join(address, false);
    idle::EXPERIENCE.expect(&mut wire, false);
    assert!(!earned.try_exists().unwrap());
    let before = SystemTime::now();
    leave(&mut wire, false);
    let after = SystemTime::now();
    let saved = fs::read(&earned).unwrap();
    idle::assert_snapshot(&saved, &original, before, after);
    // The header uses the live level, which defaults to zero when absent.
    assert_eq!(SaveHeader::parse(&saved).unwrap().level, 0);

    // Warm admission still uses the original zero source. The published
    // snapshot prevents another grant in this process.
    let mut warm = join(address, false);
    fence_owner(&mut warm, false);
    leave(&mut warm, false);
    finish_left(writer, 2);
    assert_eq!(fs::read(&earned).unwrap(), saved);

    // Reopen the earned file read-only in a fresh process. A grant configured
    // at the supported maximum has a different total from the hydrated value.
    let (reader, address) = Host::spawn(command(
        data.path(),
        &earned,
        &cold_output,
        true,
        COLD_CONFIGURED_TOTAL,
        1,
    ));
    let mut wire = join(address, true);
    assert!(!cold_output.try_exists().unwrap());
    idle::EXPERIENCE.expect(&mut wire, true);

    fence_owner(&mut wire, true);
    assert!(!cold_output.try_exists().unwrap());
    leave(&mut wire, true);
    finish_left(reader, 1);

    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read(&earned).unwrap(), saved);
    assert!(!cold_output.try_exists().unwrap());
}
