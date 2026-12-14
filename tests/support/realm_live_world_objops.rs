//! Take the waypoint to Arcane Sanctuary and operate the nearest teleport pad
//! (0x13, object type 2). The player lands beside its partner with the teleport
//! flag set in 0x15. Operating the partner returns the player to the first pad.

use super::*;

const PAD_HOPPER: CharacterFixture = CharacterFixture {
    name: "PadHopper",
    ..PRIMARY_CHARACTER
};
const PAD_WATCHER: CharacterFixture = CharacterFixture {
    name: "PadWatcher",
    ..SECONDARY_CHARACTER
};
const PAD_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 800 << 8),
    (11, 800 << 8),
    (12, 1),
];
const WAYPOINT_NORMAL_BITS: usize = 643;
const ROGUE_ENCAMPMENT: u8 = 0x01;
const ARCANE_SANCTUARY: u8 = 0x4a;
const LUT_GHOLEIN: u16 = 0x28;
const OPERATE_WAYPOINT: u8 = 23;
const OPERATE_TELEPORT_PAD: u8 = 27;
const PAD_BUDGET: u32 = 300;
/// Open-cell route from the Arcane Sanctuary waypoint's arrival (`[25448, 5448]`) west to the
/// nearest teleport pad (`[25396, 5447]`) on `COMMITTED_MAP_SEED`.
const PAD_ROUTE: &[[i32; 2]] = &[[25441, 5447], [25433, 5447], [25425, 5447], [25417, 5447], [25409, 5447], [25401, 5447], [25398, 5447]];

/// The waypoint ids of Rogue Encampment and the Arcane Sanctuary (levels.bin), the waypoint and
/// teleport pad classes (objects.bin `OperateFn`).
fn pad_tables(data: &Path) -> ([u8; 2], BTreeSet<u16>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let ids = [ROGUE_ENCAMPMENT, ARCANE_SANCTUARY].map(|level| levels[4 + usize::from(level) * 0x220 + 0xe4]);
    assert!(ids.iter().all(|&id| id != 0xff), "waypoint ids {ids:?}");
    let objects = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let count = u32::from_le_bytes(objects[..4].try_into().unwrap()) as usize;
    let with = |operate: u8| (0..count).filter(|class| objects[4 + class * 0x1c0 + 0x1b3] == operate).map(|class| class as u16).collect::<BTreeSet<_>>();
    (ids, with(OPERATE_WAYPOINT), with(OPERATE_TELEPORT_PAD))
}

fn pad_exchange(seat: &mut Seat, log: &mut Vec<Vec<u8>>) {
    seat.ping_sent = Instant::now();
    seat.send(&ADMISSION_PING);
    let before = seat.position();
    loop {
        let frame = next_frame(&mut seat.wire).unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
        log.push(frame.clone());
        if seat.handle(&frame) {
            break;
        }
    }
    seat.exchanges += 1;
    if seat.position() == before {
        seat.idle += 1;
    }
}

/// Operates teleport pad `pad` until the player is relocated; the 0x15 point.
fn hop(seat: &mut Seat, log: &mut Vec<Vec<u8>>, pad: u32) -> [i32; 2] {
    let guid = seat.guid.expect("traveller guid");
    let before = seat.reassigns.len();
    for attempt in 0..PAD_BUDGET {
        if let Some(&(_, at, _)) = seat.reassigns[before..].iter().find(|(unit, _, flag)| *unit == guid && *flag == 1) {
            return at;
        }
        if attempt % 10 == 0 {
            seat.send(&interact_object(pad));
        }
        pad_exchange(seat, log);
    }
    panic!("pad {pad} did not relocate the player: {}", seat.summary());
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_hops_the_arcane_sanctuary_teleport_pads() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes, pad_classes) = pad_tables(data_path);
    assert!(!pad_classes.is_empty(), "objects.bin has no teleport pads");
    let dir = tempfile::tempdir().unwrap();
    let save_path = dir.path().join("PadHopper.d2s");
    let peer_path = dir.path().join("PadWatcher.d2s");
    let mut save = live_save(PAD_HOPPER, PAD_STATS, &[], &tables);
    for id in wp_ids {
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    fs::write(&save_path, save).unwrap();
    fs::write(&peer_path, live_save(PAD_WATCHER, ALPHA_STATS, &[], &tables)).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&save_path)
        .arg("--peer-save")
        .arg(&peer_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let mut seat = Seat::new(PAD_HOPPER.name, ready_saved_character(address, false, false, PAD_HOPPER));
    let mut observer = Seat::new(PAD_WATCHER.name, ready_saved_character(address, false, false, PAD_WATCHER));
    send_join_act(&mut seat.wire);
    send_join_act(&mut observer.wire);
    until_ready(&mut [&mut seat, &mut observer]);
    let observer_guid = observer.guid.expect("observer guid");
    let mut log = Vec::new();
    let removed = seat.players_removed.len();
    leave(&mut observer);
    for _ in 0..40 {
        pad_exchange(&mut seat, &mut log);
        if seat.players_removed[removed..].contains(&observer_guid) {
            break;
        }
    }

    // The Rogue Encampment waypoint, then 0x49 to the Arcane Sanctuary.
    for &step in &[[4481, 4628], [4496, 4627], [4498, 4617]] {
        seat.order = None;
        for _ in 0..PAD_BUDGET {
            if seat.approach(step, 3) {
                break;
            }
            pad_exchange(&mut seat, &mut log);
        }
    }
    let menu_from = log.len();
    let mut town_wp = None;
    for attempt in 0..PAD_BUDGET {
        if let Some(menu) = log[menu_from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            town_wp = Some(u32::from_le_bytes(menu[1..5].try_into().unwrap()));
            break;
        }
        let position = seat.position().expect("placed");
        let nearest = seat.objects.iter().filter(|(_, (class, _))| wp_classes.contains(class)).min_by_key(|(_, (_, at))| distance(position, *at)).map(|(&guid, &(_, at))| (guid, at));
        if let Some((guid, at)) = nearest
            && seat.approach(at, 4)
            && attempt % 10 == 0
        {
            seat.send(&interact_object(guid));
        }
        pad_exchange(&mut seat, &mut log);
    }
    let town_wp = town_wp.unwrap_or_else(|| panic!("no 0x63 waypoint menu: {}", seat.summary()));
    let travel_from = log.len();
    let mut take = vec![0x49];
    take.extend_from_slice(&town_wp.to_le_bytes());
    take.extend_from_slice(&u32::from(ARCANE_SANCTUARY).to_le_bytes());
    seat.send(&take);
    seat.objects.clear();
    seat.monsters.clear();
    seat.wire.get_mut().set_read_timeout(Some(Duration::from_secs(90))).unwrap();
    let mut load = None;
    for _ in 0..PAD_BUDGET {
        pad_exchange(&mut seat, &mut log);
        if let Some(at) = log[travel_from..].iter().position(|f| f[0] == 0x03)
            && log[travel_from + at..].iter().any(|f| f.as_slice() == [0x04])
        {
            load = Some(travel_from + at);
            break;
        }
    }
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let load = load.unwrap_or_else(|| panic!("no 0x03/0x04 to the Arcane Sanctuary: {}", seat.summary()));
    match ServerMessage::decode(&log[load]) {
        Ok(ServerMessage::LoadAct(act)) => assert_eq!((act.act, act.town_area), (1, LUT_GHOLEIN)),
        other => panic!("Arcane Sanctuary LoadAct: {other:?}"),
    }
    for _ in 0..8 {
        pad_exchange(&mut seat, &mut log);
    }

    // Run to the nearest pad and operate it.
    for &step in PAD_ROUTE {
        seat.order = None;
        for _ in 0..PAD_BUDGET {
            if seat.approach(step, 2) {
                break;
            }
            pad_exchange(&mut seat, &mut log);
        }
    }
    let position = seat.position().expect("placed");
    let (pad, (pad_class, pad_at)) = seat
        .objects
        .iter()
        .filter(|(_, (class, _))| pad_classes.contains(class))
        .min_by_key(|(_, (_, at))| distance(position, *at))
        .map(|(&guid, &object)| (guid, object))
        .unwrap_or_else(|| panic!("no teleport pad near {position:?}: {:?}", seat.objects));
    assert!(distance(position, pad_at) <= 6, "the route ends beside the pad: {position:?} -> {pad_at:?}");
    let landed = hop(&mut seat, &mut log, pad);
    for _ in 0..8 {
        pad_exchange(&mut seat, &mut log);
    }
    assert!(distance(landed, pad_at) > 6, "the pad moved the player away: {pad_at:?} -> {landed:?}");
    // Land on a free cell beside another pad of the same class.
    let (partner, partner_at) = seat
        .objects
        .iter()
        .filter(|&(&guid, &(class, at))| guid != pad && class == pad_class && distance(landed, at) <= 4)
        .map(|(&guid, &(_, at))| (guid, at))
        .next()
        .unwrap_or_else(|| panic!("no pad of class {pad_class} beside the landing {landed:?}: {:?}", seat.objects));

    // The partner moves the player on, beside another pad of the class.
    let back = hop(&mut seat, &mut log, partner);
    for _ in 0..8 {
        pad_exchange(&mut seat, &mut log);
    }
    assert!(distance(back, partner_at) > 6, "the partner moved the player away: {partner_at:?} -> {back:?}");
    assert!(
        seat.objects.iter().any(|(&guid, &(class, at))| guid != partner && class == pad_class && distance(back, at) <= 4),
        "no pad of class {pad_class} beside {back:?} (first pad {pad} at {pad_at:?}): {:?}",
        seat.objects
    );
    eprintln!("objops live-world: pad {pad} {pad_at:?} -> {landed:?} beside {partner} {partner_at:?} -> {back:?}");

    leave(&mut seat);
    stop(server, "objops");
}
