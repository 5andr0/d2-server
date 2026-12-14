//! A test client for `serve-tcpip`: it creates or joins the open game with a level 1 character
//! made at run time (or a save file given with `--save`), uploads it, enters the game and prints
//! the end-of-game messages it gets: 0xB0, every 0xB3 save part and 0x06. A complete returned
//! save is written to `<name>-returned.d2s` in the working directory. It pings the server every
//! two seconds, leaves with 0x69 after `--leave-after SECONDS` if given, and exits when the
//! server closes the connection.
//!
//! ```text
//! tcpip_client HOST:PORT [--create] [--name NAME] [--class 0-6] [--save FILE] [--leave-after SECONDS]
//! ```

use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use d2_gs::d2gs_compression::Inbound;
use d2_gs::d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c_frame_len};
use d2_gs::movement::MoveCommand;
use d2_gs::open_game::{ReturnAssembler, join_request, upload_parts};
use d2_save::save_header::{MAGIC, VERSION, checksum};
use d2_save::save_sections::{CharStat, STATS_OFFSET, SKILL_COUNT, encode_stats};

/// The 0x67 game flags of an expansion game.
const EXPANSION_GAME_FLAGS: u32 = 0x0010_0004;
const PING_EVERY: Duration = Duration::from_secs(2);

struct Options {
    address: String,
    create: bool,
    name: String,
    class_id: u8,
    save: Option<String>,
    leave_after: Option<Duration>,
}

fn options() -> Result<Options, String> {
    let mut args = env::args().skip(1);
    let address = args.next().ok_or("usage: tcpip_client HOST:PORT [--create] [--name NAME] [--class 0-6] [--save FILE] [--leave-after SECONDS]")?;
    let mut options = Options { address, create: false, name: "TcpClient".into(), class_id: 1, save: None, leave_after: None };
    while let Some(flag) = args.next() {
        let mut value = || args.next().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--create" => options.create = true,
            "--name" => options.name = value()?,
            "--class" => options.class_id = value()?.parse().map_err(|_| "--class takes 0 to 6")?,
            "--save" => options.save = Some(value()?),
            "--leave-after" => {
                let seconds: u64 = value()?.parse().map_err(|_| "--leave-after takes whole seconds")?;
                options.leave_after = Some(Duration::from_secs(seconds));
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if options.name.is_empty() || options.name.len() > 15 || options.class_id > 6 {
        return Err("the name takes 1 to 15 characters, the class 0 to 6".into());
    }
    Ok(options)
}

/// A level 1 expansion character with no items, quests or skills.
fn fresh_save(name: &str, class_id: u8) -> Vec<u8> {
    let mut bytes = vec![0; STATS_OFFSET];
    bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
    bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
    for offset in [641, 665, 689] {
        bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
    }
    bytes[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
    // Strength, energy, dexterity, vitality, then life, mana and stamina (current and maximum,
    // in 1/256 points) and the level.
    let stats: Vec<CharStat> = [(0, 20), (1, 15), (2, 20), (3, 25), (6, 50 << 8), (7, 50 << 8), (8, 15 << 8), (9, 15 << 8), (10, 90 << 8), (11, 90 << 8), (12, 1)]
        .into_iter()
        .map(|(id, value)| CharStat { id, param: 0, value })
        .collect();
    let stats = encode_stats(&stats, |id| match id {
        0..=3 => Some((10, 0)),
        6..=11 => Some((21, 0)),
        12 => Some((7, 0)),
        _ => None,
    })
    .expect("the stats of a fresh character");
    bytes.extend_from_slice(&stats);
    bytes.extend_from_slice(b"if");
    bytes.extend_from_slice(&[0; SKILL_COUNT]);
    bytes.extend_from_slice(b"JM\0\0");
    bytes.extend_from_slice(b"JM\0\0");
    bytes.extend_from_slice(b"jfkf\0");
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
    bytes[20..20 + name.len()].copy_from_slice(name.as_bytes());
    // An expansion character, active in Normal Act I.
    bytes[36] = 0x20;
    bytes[40] = class_id;
    bytes[0x2a] = SKILL_COUNT as u8;
    bytes[0x2b] = 1;
    bytes[0xa8] = 0x80;
    let size = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    bytes
}

/// The next whole server message, or `None` when the stream ended between messages.
fn next_frame(wire: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut buffer = Vec::new();
    loop {
        match s2c_frame_len(&buffer) {
            FrameLen::Complete(size) if buffer.len() == size => return Ok(Some(buffer)),
            FrameLen::Unsupported => {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unknown server message {buffer:02x?}")));
            }
            FrameLen::Complete(_) | FrameLen::Incomplete => {}
        }
        let mut byte = [0];
        match wire.read(&mut byte)? {
            0 if buffer.is_empty() => return Ok(None),
            0 => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("the stream ended inside {buffer:02x?}"))),
            _ => buffer.push(byte[0]),
        }
    }
}

fn run(options: Options) -> Result<(), String> {
    let save = match &options.save {
        Some(path) => fs::read(path).map_err(|error| format!("{path}: {error}"))?,
        None => fresh_save(&options.name, options.class_id),
    };
    let socket = TcpStream::connect(&options.address).map_err(|error| format!("connect {}: {error}", options.address))?;
    socket.set_nodelay(true).ok();
    let mut writer = socket.try_clone().map_err(|error| error.to_string())?;
    let mut wire = Inbound::new(socket);
    let mut greeting = [0; 2];
    wire.read_exact(&mut greeting).map_err(|error| format!("the greeting: {error}"))?;
    if greeting[0] != 0xaf {
        return Err(format!("unexpected greeting {greeting:02x?}"));
    }
    wire.apply_compression_info(&greeting, &mut Vec::new());
    println!("connected to {}, greeting {greeting:02x?}", options.address);

    let logon = if options.create {
        ClientMessage::NewGame(c2s::NewGame {
            game_name: b"TcpClient".to_vec(),
            game_type: 2,
            class_id: options.class_id,
            template: 0,
            difficulty: 0,
            client_name: options.name.as_bytes().to_vec(),
            arena: 0,
            game_flags: EXPANSION_GAME_FLAGS,
            unused_2b: 0,
            unused_2c: 0,
            locale: 0,
        })
    } else {
        ClientMessage::JoinGame(join_request(0, options.class_id, true, 0, options.name.as_bytes()))
    };
    writer.write_all(&logon.encode()).map_err(|error| error.to_string())?;
    // The readiness messages 0x01, 0x00 and 0x02, or a refusal.
    for _ in 0..3 {
        let frame = next_frame(&mut wire).map_err(|error| error.to_string())?.ok_or("the server closed the connection before the game was ready")?;
        println!("ready: {frame:02x?}");
        if frame[0] == 0xb4 {
            return Err(format!("the server refused the join: {frame:02x?}"));
        }
    }
    let parts = upload_parts(&save).map_err(|error| format!("the save upload: {error:?}"))?;
    for part in parts {
        writer.write_all(&ClientMessage::SaveUpload(part).encode()).map_err(|error| error.to_string())?;
    }
    writer.write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode()).map_err(|error| error.to_string())?;
    println!("uploaded {} bytes of {}, sent JoinAct", save.len(), options.name);

    let started = Instant::now();
    let stop = Arc::new(AtomicBool::new(false));
    let pinger = {
        let stop = Arc::clone(&stop);
        let mut writer = writer.try_clone().map_err(|error| error.to_string())?;
        let leave_after = options.leave_after;
        thread::spawn(move || {
            let mut left = false;
            while !stop.load(Ordering::Relaxed) {
                let tick = started.elapsed().as_millis() as u32;
                if writer.write_all(&MoveCommand::Ping { tick, delay: 0 }.encode()).is_err() {
                    return;
                }
                if let Some(after) = leave_after
                    && !left
                    && started.elapsed() >= after
                {
                    println!("leaving with 0x69");
                    left = writer.write_all(&[0x69]).is_ok();
                }
                thread::sleep(PING_EVERY);
            }
        })
    };

    let mut assembler = ReturnAssembler::new();
    let mut seen = [false; 3];
    let mut frames = 0_u64;
    let result = loop {
        let frame = match next_frame(&mut wire) {
            Ok(Some(frame)) => frame,
            Ok(None) => break Ok(()),
            // The server closes its socket after 0x06 without reading the last pings.
            Err(error) if seen[2] && matches!(error.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => break Ok(()),
            Err(error) => break Err(format!("reading: {error}")),
        };
        frames += 1;
        let at = started.elapsed().as_secs_f32();
        match frame[0] {
            0x06 => {
                seen[2] = true;
                println!("[{at:8.2}s] 0x06 {frame:02x?}");
            }
            0xb0 => {
                seen[0] = true;
                println!("[{at:8.2}s] 0xB0 {frame:02x?}");
            }
            0xb3 => {
                let Ok(ServerMessage::SavePart(part)) = ServerMessage::decode(&frame) else {
                    break Err(format!("an undecodable 0xB3 {frame:02x?}"));
                };
                println!("[{at:8.2}s] 0xB3 first {} size {} part {} bytes", part.first_part, part.save_size, part.data.len());
                match assembler.push(&part) {
                    Ok(Some(returned)) => {
                        seen[1] = true;
                        let path = format!("{}-returned.d2s", options.name);
                        match fs::write(&path, &returned) {
                            Ok(()) => println!("[{at:8.2}s] the returned save is complete: {} bytes, written to {path}", returned.len()),
                            Err(error) => println!("[{at:8.2}s] the returned save is complete: {} bytes, not written: {error}", returned.len()),
                        }
                    }
                    Ok(None) => {}
                    Err(error) => break Err(format!("the returned save: {error:?}")),
                }
            }
            0xb4 => println!("[{at:8.2}s] 0xB4 {frame:02x?}"),
            _ => {}
        }
    };
    stop.store(true, Ordering::Relaxed);
    pinger.join().ok();
    println!(
        "the connection ended after {frames} messages: 0xB0 {}, a complete save {}, 0x06 {}",
        yes(seen[0]),
        yes(seen[1]),
        yes(seen[2])
    );
    result
}

fn yes(seen: bool) -> &'static str {
    if seen { "received" } else { "MISSING" }
}

fn main() -> ExitCode {
    match options().and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tcpip_client: {error}");
            ExitCode::FAILURE
        }
    }
}
