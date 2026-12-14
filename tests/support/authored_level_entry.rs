use super::*;
use authored_idle_experience as idle;

const CHARACTER: CharacterFixture = CharacterFixture {
    name: "TownEntry",
    class_id: 0,
    strength: None,
    ranks: &[(4, 3)],
};
pub(super) const LEAVE_TOWN: (&[u8], &[u8]) = (
    &[0x07, 19, 0, 29, 0, 2, 0x08, 20, 0, 29, 0, 1],
    &[0x08, 0x44, 0xcc, 0xe6, 0xba, 0x36, 0xa7, 0x37],
);
pub(super) const ENTER_TOWN: (&[u8], &[u8]) = (
    &[
        0x91, 0, 0x9a, 0, 0x93, 0, 0x09, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x07, 20, 0, 29, 0, 1, 0x08,
        19, 0, 29, 0, 2,
    ],
    &[
        0x1c, 0x01, 0xf0, 0x27, 0x1f, 0xa6, 0x0e, 0xdb, 0x6d, 0xb6, 0xdb, 0x6d, 0xb6, 0xdb, 0x6d,
        0xb6, 0xdb, 0x6d, 0xb6, 0xdb, 0x68, 0x9a, 0x9c, 0xdd, 0x1b, 0x33, 0x9a, 0xe0,
    ],
);
const ENTER_WITH_DECOYS: (&[u8], &[u8]) = (
    &[0x07, 20, 0, 29, 0, 1, 0x08, 19, 0, 29, 0, 2],
    &[0x08, 0x44, 0xd4, 0xe6, 0xe8, 0xd9, 0x9c, 0xd7],
);
const SAME_LEVEL_DIFF: (&[u8], &[u8]) = (
    &[0x07, 23, 0, 29, 0, 1, 0x08, 20, 0, 29, 0, 1],
    &[0x08, 0x44, 0x6f, 0x39, 0xba, 0x36, 0xa7, 0x37],
);
const RAW_PONG: [u8; 33] = {
    let mut bytes = [0; 33];
    bytes[0] = 0x8f;
    bytes
};
const PONG: (&[u8], &[u8]) = (&RAW_PONG, &[0x07, 0x1f, 0x7f, 0xff, 0xff, 0xff, 0xc0]);
const LEAVE_TAIL: (&[u8], &[u8]) = (&[0x05, 0x06], &[0x03, 0x61, 0x08]);

fn input_save(normal_intro2: u8) -> Vec<u8> {
    let mut source = CHARACTER.realm_save(1);
    assert_eq!(&source[713..717], &[0x01, 0x77, 0x34, 0]);
    // Every decoy would yield a different Act I ID if the wrong bank or difficulty won.
    source[717] = 0x04; // Normal Intro1: 0x94.
    source[741] = normal_intro2;
    source[749] = 0x08; // Nightmare Intro2: 0x96.
    source[757] = 0x10; // Hell Intro2: 0x9b.
    finalize_character_save(&mut source);
    source
}

pub(super) fn authored_archives() -> tempfile::TempDir {
    // Town and outside level use different authored DS1s and physical Def rows.
    // Four town cells also support the unlinked same-level partition control.
    const TOWN_WIDTH: usize = 4;
    let mut town = vec![0; 12 + 5 * TOWN_WIDTH * 4];
    town[4..8].copy_from_slice(&((TOWN_WIDTH - 1) as u32).to_le_bytes());
    for cell in town[12 + TOWN_WIDTH * 4..12 + 2 * TOWN_WIDTH * 4].chunks_exact_mut(4) {
        cell.copy_from_slice(&0x0090_0002_u32.to_le_bytes());
    }
    let level = authored_room::one_cell_ds1(0x0050_0002);
    let directory = authored_room::authored_character_archives_with_ds1(&town);
    let levels_member = r"data\global\excel\levels.bin";
    let definitions_member = r"data\global\excel\leveldefs.bin";
    let presets_member = r"data\global\excel\lvlprest.bin";
    let [mut levels, mut definitions, mut presets] = {
        let mut archives = LegacyArchives::open(directory.path(), true).unwrap();
        [levels_member, definitions_member, presets_member]
            .map(|name| archives.read(name).unwrap().unwrap().bytes)
    };
    const LEVEL_WIDTH: usize = 0x220;
    const DEFINITION_WIDTH: usize = 0x9c;
    const PRESET_WIDTH: usize = 432;
    let level_start = levels.len();
    assert_eq!(level_start, 4 + 2 * LEVEL_WIDTH);
    levels.resize(level_start + LEVEL_WIDTH, 0);
    levels[0..4].copy_from_slice(&3_u32.to_le_bytes());
    levels[level_start..level_start + 2].copy_from_slice(&2_u16.to_le_bytes());
    levels[level_start + 0xe4] = 0xff;

    let definition_start = definitions.len();
    assert_eq!(definition_start, 4 + 2 * DEFINITION_WIDTH);
    definitions.resize(definition_start + DEFINITION_WIDTH, 0);
    definitions[0..4].copy_from_slice(&3_u32.to_le_bytes());
    definitions[definition_start + 0x30..definition_start + 0x34]
        .copy_from_slice(&2_u32.to_le_bytes());

    let preset_start = presets.len();
    assert_eq!(preset_start, 4 + 3 * PRESET_WIDTH);
    presets.resize(preset_start + PRESET_WIDTH, 0);
    presets[0..4].copy_from_slice(&4_u32.to_le_bytes());
    let outside = &mut presets[preset_start..];
    outside[0..4].copy_from_slice(&3_u32.to_le_bytes()); // Physical Def 3.
    outside[4..8].copy_from_slice(&2_u32.to_le_bytes()); // Level ordinal 2.
    outside[0x40..0x44].copy_from_slice(&1_u32.to_le_bytes());
    let path = b"generated/level-entry-outside.ds1";
    outside[0x44..0x44 + path.len()].copy_from_slice(path);
    outside[0x1ac..0x1b0].copy_from_slice(&0b0010_u32.to_le_bytes());

    authored_room::write_archive(
        directory.path().join("d2exp.mpq"),
        &[
            (levels_member, &levels),
            (definitions_member, &definitions),
            (presets_member, &presets),
            (
                r"DATA\GLOBAL\TILES\generated\level-entry-outside.ds1",
                &level,
            ),
        ],
    );
    directory
}

struct BootstrapStream {
    socket: TcpStream,
    reads_paused: bool,
    remaining: usize,
    deadline: Instant,
}

impl Read for BootstrapStream {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.reads_paused {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if self.remaining == 0 {
            return Err(io::Error::other("bootstrap wire byte limit reached"));
        }
        // Avoid prefetching the wire block immediately after the placement frame.
        let len = output.len().min(1);
        let read = self.socket.read(&mut output[..len])?;
        self.remaining -= read;
        Ok(read)
    }
}

fn join(address: SocketAddr, huffman: bool, linked: bool) -> TcpStream {
    let mut peer = connect_with_stream(address, huffman, |socket| BootstrapStream {
        socket,
        reads_paused: false,
        remaining: 4096,
        deadline: Instant::now() + SOCKET_TIMEOUT,
    });
    send_character_logon(
        &mut peer.get_mut().socket,
        CHARACTER.name,
        CHARACTER.class_id,
    );
    expect_saved_character_ready(&mut peer, false);
    send_join_act(&mut peer.get_mut().socket);
    let bootstrap_frame = peer.frames();
    assert_character_bootstrap_with_portal_flags(&mut peer, CHARACTER, 1, &[], 0);
    assert_eq!(
        receive(&mut peer),
        ServerMessage::LoadAct(s2c::LoadAct {
            act: 0,
            game_seed: 0x8123_4567,
            town_area: 1,
            object_seed: 0xfedc_ba98,
        })
    );
    assert_eq!(
        receive(&mut peer),
        ServerMessage::ActTimer(s2c::ActTimer {
            index: 3,
            ticks: 61,
            eclipse: 1,
        })
    );
    let visible_town_tiles = if linked { 20..21 } else { 20..23 };
    for x in visible_town_tiles {
        assert_eq!(
            receive(&mut peer),
            ServerMessage::RoomAdd(s2c::RoomAdd { x, y: 29, area: 1 })
        );
    }
    assert_eq!(
        receive(&mut peer),
        ServerMessage::Reassign(s2c::Reassign {
            unit_type: 0,
            unit_id: 1,
            x: if linked { 100 } else { 109 },
            y: 145,
            reassign: 1,
        })
    );
    let egress = finish_load_block(&mut peer, bootstrap_frame, huffman);
    assert_eq!(peer.dropped_frames(), 0);
    peer.get_mut().reads_paused = true;
    assert_eq!(
        peer.read(&mut [0])
            .expect_err("extra data after the initial town placement")
            .kind(),
        io::ErrorKind::WouldBlock
    );
    let mut wire = peer.into_inner().socket;
    if !egress {
        idle::LOAD_COMPLETE.expect(&mut wire, huffman);
    }
    wire
}

#[track_caller]
fn expect_wire(wire: &mut TcpStream, huffman: bool, (raw, framed): (&[u8], &[u8]), step: &str) {
    let expected = if huffman { framed } else { raw };
    let mut observed = vec![0; expected.len()];
    wire.read_exact(&mut observed)
        .unwrap_or_else(|error| panic!("{step} (Huffman={huffman}): {error}"));
    assert_eq!(observed, expected, "{step} (Huffman={huffman})");
}

fn walk(wire: &mut TcpStream, x: u16, y: u16) {
    wire.write_all(&ClientMessage::Move(MoveCommand::Walk(Position { x, y })).encode())
        .unwrap();
}

#[track_caller]
fn fence(wire: &mut TcpStream, huffman: bool, step: &str) {
    // The following dispatch's Pong precedes movement in that dispatch.
    // A second Pong catches any output from the first if the walk and Ping coalesced.
    for _ in 0..2 {
        wire.write_all(&ADMISSION_PING).unwrap();
        expect_wire(wire, huffman, PONG, step);
    }
}

fn prepared_command(data: &Path, save: &Path, huffman: bool, linked: bool) -> Command {
    let mut command = Host::character_command(data, save, huffman, 1);
    let (width, x) = if linked { ("1", "100") } else { ("4", "109") };
    command
        .args([
            "--prepared-room",
            "4",
            "0",
            "0",
            width,
            "1",
            "20",
            "29",
            x,
            "145",
            "128",
        ])
        .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"]);
    if linked {
        command
            .args(["--prepared-neighborhood", "single-room"])
            .args([
                "--prepared-level-link",
                "2",
                "0",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "128",
                "100",
                "145",
                "99",
                "145",
            ]);
    } else {
        for x in ["0", "1", "2", "3"] {
            command.args(["--prepared-room-rect", x, "0", "1", "1"]);
        }
    }
    command
}

#[test]
fn scalar_character_executable_authored_level_entry_npc_flags() {
    let data = authored_archives();
    for huffman in [false, true] {
        for (linked, normal_intro2) in [(true, 0x62), (true, 0x00), (false, 0x62)] {
            let directory = tempfile::tempdir().unwrap();
            let save = directory.path().join("TownEntry.d2s");
            let original = input_save(normal_intro2);
            fs::write(&save, &original).unwrap();
            let (host, address) =
                Host::spawn(prepared_command(data.path(), &save, huffman, linked));
            let mut wire = join(address, huffman, linked);
            fence(&mut wire, huffman, "ready in town");
            if linked {
                walk(&mut wire, 100, 146);
                fence(&mut wire, huffman, "same-room walk to the unlinked edge");
                walk(&mut wire, 99, 146);
                fence(&mut wire, huffman, "blocked step across the unlinked edge");
                walk(&mut wire, 100, 145);
                fence(&mut wire, huffman, "return to the town endpoint");

                let enter = if normal_intro2 == 0 {
                    ENTER_WITH_DECOYS
                } else {
                    ENTER_TOWN
                };
                for _ in 0..2 {
                    walk(&mut wire, 99, 145);
                    expect_wire(&mut wire, huffman, LEAVE_TOWN, "town-to-outside visibility");
                    fence(&mut wire, huffman, "outside level is quiet");
                    walk(&mut wire, 100, 145);
                    expect_wire(&mut wire, huffman, enter, "outside-to-town commit");
                    fence(&mut wire, huffman, "town entry has no trailing output");
                }
            } else {
                walk(&mut wire, 110, 145);
                expect_wire(
                    &mut wire,
                    huffman,
                    SAME_LEVEL_DIFF,
                    "same-level room visibility",
                );
                fence(
                    &mut wire,
                    huffman,
                    "same-level crossing has only room edges",
                );
                walk(&mut wire, 99, 145);
                fence(
                    &mut wire,
                    huffman,
                    "without a configured link the outside level stays hidden",
                );
            }

            wire.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
                .unwrap();
            idle::TERMINATED.expect(&mut wire, huffman);
            expect_wire(&mut wire, huffman, LEAVE_TAIL, "graceful exit");
            assert_eq!(wire.read(&mut [0]).unwrap(), 0, "data after exit");
            host.finish();
            assert_eq!(fs::read(&save).unwrap(), original);
            assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
        }
    }
}
