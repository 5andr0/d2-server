//! Nightmare and Hell sessions check the difficulty byte, arena flags and
//! separate save banks. Travelling with Warriv must unlock Lut Gholein only
//! for the active difficulty. Nightmare uses act byte 0xA9, waypoint bytes
//! 665..689 and NPC introduction bytes 725..733 and 749..757. Hell uses act
//! byte 0xAA and waypoint bytes 689..713.
//!
//! In Hell the traveller checks wilderness monsters from Cold Plains through
//! Black Marsh and uses a healing well. Attribute updates and the departure
//! save must reflect the restored stats.

use super::*;

const DIFF_HERO: CharacterFixture = CharacterFixture {
    name: "DiffHero",
    ..PRIMARY_CHARACTER
};
const DIFF_ALLY: CharacterFixture = CharacterFixture {
    name: "DiffAlly",
    ..SECONDARY_CHARACTER
};

const QUEST_BANKS_BASE: usize = 345;
const QUEST_BANK_STRIDE: usize = 96;
const QUEST_ANDARIEL: usize = 6;
const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_BANK_BASE: usize = 641;
const WAYPOINT_BANK_STRIDE: usize = 24;
const NPC_INTRO_BASE: usize = 717;
const NPC_SECONDARY_INTRO_BASE: usize = 741;
const TITLE_PROGRESSION_OFFSET: usize = 0x25;
const ACT_BYTE_BASE: usize = 0xa8;

const WARRIV_ACT1: u16 = 0x9b;
const ROGUE_ENCAMPMENT: u8 = 0x01;
const COLD_PLAINS: u8 = 0x03;
const STONY_FIELD: u8 = 0x04;
const DARK_WOOD: u8 = 0x05;
const BLACK_MARSH: u8 = 0x06;
const OUTER_CLOISTER: u8 = 0x1b;
const JAIL_1: u8 = 0x1d;
const INNER_CLOISTER: u8 = 0x20;
const CATACOMBS_2: u8 = 0x23;
const LUT_GHOLEIN: u8 = 0x28;
const DRY_HILLS: u8 = 0x2a;
const FAR_OASIS: u8 = 0x2b;
const LOST_CITY: u8 = 0x2c;
const CANYON_OF_THE_MAGI: u8 = 0x2e;

const DIFF_BUDGET: u32 = 350;

/// Verified open-cell route from Lut Gholein's start (`[5153, 5203]`) to Lut Gholein's waypoint
/// (`[5069, 5084]`) on `COMMITTED_MAP_SEED`.
const LUT_GHOLEIN_WAYPOINT_ROUTE: &[[u16; 2]] = &[
    [5145, 5203], [5145, 5195], [5139, 5193], [5131, 5193], [5123, 5193], [5115, 5193],
    [5110, 5190], [5102, 5190], [5094, 5190], [5090, 5186], [5090, 5178], [5090, 5170],
    [5090, 5162], [5090, 5154], [5090, 5146], [5090, 5138], [5087, 5133], [5084, 5128],
    [5084, 5120], [5084, 5112], [5084, 5104], [5081, 5099], [5074, 5098], [5071, 5093],
    [5071, 5086],
];

const HEALTHY_HERO_STATS: &[(u32, u32)] = &[
    (0, 80),
    (1, 30),
    (2, 60),
    (3, 40),
    (6, 800 << 8),
    (7, 800 << 8),
    (8, 200 << 8),
    (9, 200 << 8),
    (10, 200 << 8),
    (11, 200 << 8),
    (12, 60),
];

const DAMAGED_HELL_STATS: &[(u32, u32)] = &[
    (0, 80),
    (1, 30),
    (2, 60),
    (3, 40),
    (6, 200 << 8),
    (7, 800 << 8),
    (8, 50 << 8),
    (9, 200 << 8),
    (10, 40 << 8),
    (11, 200 << 8),
    (12, 80),
];

struct DiffTables {
    wp_ids: BTreeMap<u8, u8>,
    wp_classes: BTreeSet<u16>,
    well_classes: BTreeSet<u16>,
    nmon_pools: BTreeMap<u8, BTreeSet<u16>>,
}

fn load_diff_tables(data: &Path) -> DiffTables {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let level_count = u32::from_le_bytes(levels_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_ids = BTreeMap::new();
    let mut nmon_pools = BTreeMap::new();
    for level in [
        ROGUE_ENCAMPMENT,
        COLD_PLAINS,
        STONY_FIELD,
        DARK_WOOD,
        BLACK_MARSH,
        OUTER_CLOISTER,
        JAIL_1,
        INNER_CLOISTER,
        CATACOMBS_2,
        LUT_GHOLEIN,
        DRY_HILLS,
        FAR_OASIS,
        LOST_CITY,
        CANYON_OF_THE_MAGI,
    ] {
        assert!(usize::from(level) < level_count);
        let row = &levels_bytes[4 + usize::from(level) * 0x220..4 + (usize::from(level) + 1) * 0x220];
        let id = row[0xe4];
        assert_ne!(id, 0xff);
        wp_ids.insert(level, id);
        let mut pool = BTreeSet::new();
        for k in 0..25 {
            let class = i16::from_le_bytes([row[0x68 + 2 * k], row[0x68 + 2 * k + 1]]);
            if class < 0 {
                break;
            }
            pool.insert(class as u16);
        }
        nmon_pools.insert(level, pool);
    }
    let objects_bytes = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let obj_count = u32::from_le_bytes(objects_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_classes = BTreeSet::new();
    let mut well_classes = BTreeSet::new();
    for class in 0..obj_count {
        match objects_bytes[4 + class * 0x1c0 + 0x1b3] {
            23 => {
                wp_classes.insert(class as u16);
            }
            22 => {
                well_classes.insert(class as u16);
            }
            _ => {}
        }
    }
    assert!(!wp_classes.is_empty());
    assert!(!well_classes.is_empty());
    DiffTables { wp_ids, wp_classes, well_classes, nmon_pools }
}

fn ready_saved_character_for_difficulty(
    address: SocketAddr,
    character: CharacterFixture,
    difficulty: u8,
) -> Inbound<TcpStream> {
    let mut peer = connect(address, false);
    send_character_logon(&mut peer, character.name, character.class_id);
    assert_eq!(
        receive(&mut peer),
        ServerMessage::GameFlags(s2c::GameFlags {
            difficulty,
            arena_flags: 0x0010_0004 | (u32::from(difficulty) << 12),
            expansion: 1,
            ..Default::default()
        }),
        "0x01 GameFlags must match difficulty {difficulty}",
    );
    assert!(matches!(receive(&mut peer), ServerMessage::GameLoading(_)));
    assert!(matches!(receive(&mut peer), ServerMessage::LoadSuccessful(_)));
    peer
}

fn prepare_difficulty_save(
    character: CharacterFixture,
    stats: &[(u32, u32)],
    difficulty: u8,
    wp_ids: &[u8],
    andariel_done: bool,
    tables: &ItemSaveTables,
) -> Vec<u8> {
    let mut bytes = live_save(character, stats, &[], tables);
    // Expansion title progression: 5 for Nightmare (Slayer), 10 for Hell (Champion/Patriarch).
    bytes[TITLE_PROGRESSION_OFFSET] = difficulty * 5;
    // Set level header byte to match stats.
    if let Some(&(_, lvl)) = stats.iter().find(|&&(id, _)| id == 12) {
        bytes[0x2b] = lvl as u8;
    }
    // Set all three act bytes to Act I (`0x80`).
    for d in 0..3 {
        bytes[ACT_BYTE_BASE + d] = 0x80;
    }
    if andariel_done {
        let q_off = QUEST_BANKS_BASE + usize::from(difficulty) * QUEST_BANK_STRIDE + 2 * QUEST_ANDARIEL;
        bytes[q_off] |= 1;
    }
    assert_eq!(&bytes[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    let wp_bank = WAYPOINT_BANK_BASE + usize::from(difficulty) * WAYPOINT_BANK_STRIDE;
    assert_eq!(&bytes[wp_bank..wp_bank + 2], &[0x02, 0x01]);
    for &id in wp_ids {
        bytes[wp_bank + 2 + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut bytes);
    bytes
}

fn waypoint_bit_set(save: &[u8], difficulty: u8, id: u8) -> bool {
    let wp_bank = WAYPOINT_BANK_BASE + usize::from(difficulty) * WAYPOINT_BANK_STRIDE;
    &save[wp_bank..wp_bank + 2] == &[0x02, 0x01]
        && (save[wp_bank + 2 + usize::from(id / 8)] & (1 << (id % 8))) != 0
}

fn menu_has_wp(menu: &[u8], id: u8) -> bool {
    menu.len() == 21
        && menu[0] == 0x63
        && menu[5..7] == [0x02, 0x01]
        && (menu[7 + usize::from(id / 8)] & (1 << (id % 8))) != 0
}

fn logged_exchange_diff(seat: &mut Seat, log: &mut Vec<Vec<u8>>) {
    seat.ping_sent = Instant::now();
    seat.send(&ADMISSION_PING);
    let before = seat.position();
    loop {
        let frame = next_frame(&mut seat.wire)
            .unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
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

fn walk_route_diff(seat: &mut Seat, log: &mut Vec<Vec<u8>>, route: &[[u16; 2]]) {
    for (idx, &point) in route.iter().enumerate() {
        let target = cell(point);
        let tol = if idx + 1 == route.len() { 2 } else { 4 };
        let mut reached = false;
        for _ in 0..DIFF_BUDGET {
            if seat.approach(target, tol) {
                reached = true;
                break;
            }
            logged_exchange_diff(seat, log);
        }
        assert!(reached, "{}: route leg {idx} {target:?} not reached: {}", seat.name, seat.summary());
    }
}

fn reach_and_open_waypoint(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
) -> (u32, Vec<u8>) {
    let from = log.len();
    for attempt in 0..DIFF_BUDGET {
        if let Some(menu) = log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            let guid = u32::from_le_bytes(menu[1..5].try_into().unwrap());
            return (guid, menu.clone());
        }
        let pos = seat.position().unwrap_or([0, 0]);
        if let Some((guid, at)) = seat
            .objects
            .iter()
            .filter(|(_, obj)| wp_classes.contains(&obj.0))
            .min_by_key(|(_, obj)| distance(pos, obj.1))
            .map(|(&g, &(_, at))| (g, at))
        {
            if seat.approach(at, 4) && attempt % 10 == 0 {
                let mut interact = vec![0x13];
                interact.extend_from_slice(&UNIT_OBJECT.to_le_bytes());
                interact.extend_from_slice(&guid.to_le_bytes());
                seat.send(&interact);
            }
        }
        logged_exchange_diff(seat, log);
    }
    panic!(
        "{}: no 0x63 WaypointMenu: objects={:?}, {}",
        seat.name, seat.objects, seat.summary()
    );
}

fn take_waypoint(seat: &mut Seat, log: &mut Vec<Vec<u8>>, wp_guid: u32, dest_level: u8) {
    let from = log.len();
    let mut cmd = vec![0x49];
    cmd.extend_from_slice(&wp_guid.to_le_bytes());
    cmd.extend_from_slice(&u32::from(dest_level).to_le_bytes());
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    seat.send(&cmd);
    let mut arrived = false;
    for _ in 0..DIFF_BUDGET {
        logged_exchange_diff(seat, log);
        let saw_load = log[from..].iter().position(|f| f[0] == 0x03);
        let saw_dest = log[from..].iter().any(|f| {
            matches!(f.first().copied(), Some(0x07))
                && f.len() >= 6
                && f[5] == dest_level
        });
        let ready = if let Some(load) = saw_load {
            log[from + load..].iter().any(|f| f.as_slice() == [0x04]) && saw_dest
        } else {
            saw_dest
        };
        if ready {
            arrived = true;
            break;
        }
    }
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    assert!(
        arrived,
        "{}: never arrived at level {dest_level:#x} via waypoint {wp_guid}: areas={:?}",
        seat.name, seat.areas,
    );
    // Drain a few frames so monsters/objects in the destination rooms reveal cleanly.
    for _ in 0..12 {
        logged_exchange_diff(seat, log);
    }
}

fn warp_via_warriv_to_act2(seat: &mut Seat, log: &mut Vec<Vec<u8>>) {
    let mut warriv = None;
    for _ in 0..DIFF_BUDGET {
        if let Some((guid, at)) = seat
            .monsters
            .iter()
            .find(|(_, m)| m.class == WARRIV_ACT1 && m.alive)
            .map(|(&g, m)| (g, m.at))
        {
            if seat.approach(at, 3) {
                warriv = Some(guid);
                break;
            }
        }
        logged_exchange_diff(seat, log);
    }
    let guid = warriv.expect("Warriv reached in Rogue Encampment");
    let infos = seat.npc_infos.len();
    let mut got_info = false;
    for attempt in 0..DIFF_BUDGET {
        if seat.npc_infos[infos..].iter().any(|&(_, g, _)| g == guid) {
            got_info = true;
            break;
        }
        if attempt % 12 == 0 {
            if let Some(at) = seat.monsters.get(&guid).map(|m| m.at) {
                seat.approach(at, 3);
            }
            let mut init = vec![0x13];
            init.extend_from_slice(&UNIT_MONSTER.to_le_bytes());
            init.extend_from_slice(&guid.to_le_bytes());
            seat.send(&init);
        }
        logged_exchange_diff(seat, log);
    }
    assert!(got_info, "{}: no 0x27 NpcInfo from Warriv {guid}", seat.name);
    let mut talk = vec![0x2f];
    talk.extend_from_slice(&UNIT_MONSTER.to_le_bytes());
    talk.extend_from_slice(&guid.to_le_bytes());
    seat.send(&talk);
    logged_exchange_diff(seat, log);
    let from = log.len();
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    choose_npc_travel(seat, guid, LUT_GHOLEIN);
    let mut loaded = false;
    for _ in 0..DIFF_BUDGET {
        logged_exchange_diff(seat, log);
        if let Some(load) = log[from..].iter().position(|f| f[0] == 0x03 && f.len() >= 2 && f[1] == 1) {
            if log[from + load..].iter().any(|f| f.as_slice() == [0x04]) {
                loaded = true;
                break;
            }
        }
    }
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    assert!(loaded, "{}: Warriv did not LoadAct(1) into Lut Gholein", seat.name);
    // Acknowledge the Act II cutscene with 0x48 to unblock object interaction.
    seat.send(&[0x48]);
    logged_exchange_diff(seat, log);
}

fn spawn_live_difficulty_host(
    data: &std::ffi::OsStr,
    save_path: &Path,
    peer_path: &Path,
    difficulty: u8,
) -> (Host, SocketAddr) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--difficulty"])
        .arg(difficulty.to_string())
        .arg("--data-dir")
        .arg(data)
        .arg("--save")
        .arg(save_path)
        .arg("--peer-save")
        .arg(peer_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    Host::spawn(command)
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_nightmare_and_hell_tcp() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let dt = load_diff_tables(data_path);

    // =========================================================================
    // Part A: Nightmare (`difficulty = 1`) live game over TCP
    // =========================================================================
    {
        let dir = tempfile::tempdir().unwrap();
        let save_path = dir.path().join("DiffHeroNm.d2s");
        let peer_path = dir.path().join("DiffAllyNm.d2s");
        let nm_wps = [dt.wp_ids[&COLD_PLAINS]];
        let hero_save = prepare_difficulty_save(DIFF_HERO, HEALTHY_HERO_STATS, 1, &nm_wps, true, &tables);
        let ally_save = prepare_difficulty_save(DIFF_ALLY, HEALTHY_HERO_STATS, 1, &[], false, &tables);
        let orig_norm_intro = hero_save[NPC_INTRO_BASE..NPC_INTRO_BASE + 8].to_vec();
        let orig_hell_intro = hero_save[NPC_INTRO_BASE + 16..NPC_INTRO_BASE + 24].to_vec();
        fs::write(&save_path, &hero_save).unwrap();
        fs::write(&peer_path, &ally_save).unwrap();

        let (mut server, address) = spawn_live_difficulty_host(&data, &save_path, &peer_path, 1);
        let mut seat = Seat::new(
            DIFF_HERO.name,
            ready_saved_character_for_difficulty(address, DIFF_HERO, 1),
        );
        send_join_act(&mut seat.wire);
        until_ready(&mut [&mut seat]);
        let mut log = Vec::new();

        // Warp via Warriv to Nightmare Act II Lut Gholein (`0x28`), walk to its waypoint, and
        // verify the Nightmare waypoint bank (`0x63`) has Rogue Encampment + Cold Plains + Lut Gholein.
        warp_via_warriv_to_act2(&mut seat, &mut log);
        walk_route_diff(&mut seat, &mut log, LUT_GHOLEIN_WAYPOINT_ROUTE);
        let (wp_guid, menu) = reach_and_open_waypoint(&mut seat, &mut log, &dt.wp_classes);
        assert!(menu_has_wp(&menu, dt.wp_ids[&ROGUE_ENCAMPMENT]), "Nightmare menu must have Rogue Encampment WP");
        assert!(menu_has_wp(&menu, dt.wp_ids[&COLD_PLAINS]), "Nightmare menu must have Cold Plains WP");
        assert!(menu_has_wp(&menu, dt.wp_ids[&LUT_GHOLEIN]), "Nightmare menu must have Lut Gholein WP after Warriv");
        assert!(!menu_has_wp(&menu, dt.wp_ids[&STONY_FIELD]), "Nightmare menu must not have Stony Field WP");

        // Cross-act waypoint to Nightmare Cold Plains (`0x03`) and verify Nightmare `nmon` spawns (`0xAC`).
        let before_monsters: BTreeSet<u32> = seat.monsters.keys().copied().collect();
        take_waypoint(&mut seat, &mut log, wp_guid, COLD_PLAINS);
        let cp_pool = &dt.nmon_pools[&COLD_PLAINS];
        let cp_monsters: Vec<u16> = seat
            .monsters
            .iter()
            .filter(|(g, _)| !before_monsters.contains(g))
            .map(|(_, m)| m.class)
            .collect();
        assert!(!cp_monsters.is_empty(), "Nightmare Cold Plains must reveal 0xAC monsters");
        let nmon_hits = cp_monsters.iter().filter(|c| cp_pool.contains(c)).count();
        assert!(
            nmon_hits > 0,
            "Nightmare Cold Plains monsters {cp_monsters:?} should include Nightmare nmon pool {cp_pool:?}",
        );

        // Return to Nightmare Lut Gholein (`0x28`) so `.d2s` persists Act II in the Nightmare act byte.
        let (cp_wp, _) = reach_and_open_waypoint(&mut seat, &mut log, &dt.wp_classes);
        take_waypoint(&mut seat, &mut log, cp_wp, LUT_GHOLEIN);

        // Clean leave and verify Nightmare `.d2s` bank persistence and isolation.
        seat.send(&[0x69]);
        seat.drain_to_end();
        drop(seat);
        drop(server.child.stdin.take());
        server.finish();

        let saved = fs::read(&save_path).unwrap();
        assert_eq!(saved[ACT_BYTE_BASE], 0x00, "Normal act byte inactive");
        assert_eq!(saved[ACT_BYTE_BASE + 1], 0x81, "Nightmare act byte updated to Act II");
        assert_eq!(saved[ACT_BYTE_BASE + 2], 0x00, "Hell act byte inactive");
        assert!(!waypoint_bit_set(&saved, 0, dt.wp_ids[&LUT_GHOLEIN]), "Normal WP bank untouched");
        assert!(waypoint_bit_set(&saved, 1, dt.wp_ids[&LUT_GHOLEIN]), "Nightmare Lut Gholein WP persisted");
        assert!(!waypoint_bit_set(&saved, 2, dt.wp_ids[&LUT_GHOLEIN]), "Hell WP bank untouched");
        assert_eq!(&saved[NPC_INTRO_BASE..NPC_INTRO_BASE + 8], orig_norm_intro.as_slice(), "Normal intro untouched");
        assert_eq!(&saved[NPC_INTRO_BASE + 16..NPC_INTRO_BASE + 24], orig_hell_intro.as_slice(), "Hell intro untouched");
        let nm_intro_after = u64::from_le_bytes(saved[NPC_INTRO_BASE + 8..NPC_INTRO_BASE + 16].try_into().unwrap());
        let nm_secondary_intro_after = u64::from_le_bytes(saved[NPC_SECONDARY_INTRO_BASE + 8..NPC_SECONDARY_INTRO_BASE + 16].try_into().unwrap());
        assert!(nm_intro_after != 0 || nm_secondary_intro_after != 0, "Nightmare NPC intro bank persisted Warriv talk");
    }

    // =========================================================================
    // Part B: Hell (`difficulty = 2`) live game over TCP (monsters + Well healing + Act II bank)
    // =========================================================================
    {
        let dir = tempfile::tempdir().unwrap();
        let save_path = dir.path().join("DiffHeroHell.d2s");
        let peer_path = dir.path().join("DiffAllyHell.d2s");
        let hell_wps = [
            dt.wp_ids[&COLD_PLAINS],
            dt.wp_ids[&STONY_FIELD],
            dt.wp_ids[&DARK_WOOD],
            dt.wp_ids[&BLACK_MARSH],
            dt.wp_ids[&OUTER_CLOISTER],
            dt.wp_ids[&JAIL_1],
            dt.wp_ids[&INNER_CLOISTER],
            dt.wp_ids[&CATACOMBS_2],
            dt.wp_ids[&DRY_HILLS],
            dt.wp_ids[&FAR_OASIS],
            dt.wp_ids[&LOST_CITY],
            dt.wp_ids[&CANYON_OF_THE_MAGI],
        ];
        let hero_save = prepare_difficulty_save(DIFF_HERO, DAMAGED_HELL_STATS, 2, &hell_wps, true, &tables);
        let ally_save = prepare_difficulty_save(DIFF_ALLY, HEALTHY_HERO_STATS, 2, &[], false, &tables);
        fs::write(&save_path, &hero_save).unwrap();
        fs::write(&peer_path, &ally_save).unwrap();

        let (mut server, address) = spawn_live_difficulty_host(&data, &save_path, &peer_path, 2);
        let mut seat = Seat::new(
            DIFF_HERO.name,
            ready_saved_character_for_difficulty(address, DIFF_HERO, 2),
        );
        send_join_act(&mut seat.wire);
        until_ready(&mut [&mut seat]);
        let mut log = Vec::new();

        // Warp via Warriv to Hell Act II Lut Gholein (`0x28`), walk to its waypoint, and verify
        // the Hell waypoint bank is active (`0x63`).
        warp_via_warriv_to_act2(&mut seat, &mut log);
        walk_route_diff(&mut seat, &mut log, LUT_GHOLEIN_WAYPOINT_ROUTE);
        let (mut cur_wp, menu) = reach_and_open_waypoint(&mut seat, &mut log, &dt.wp_classes);
        for level in [
            ROGUE_ENCAMPMENT,
            COLD_PLAINS,
            STONY_FIELD,
            DARK_WOOD,
            BLACK_MARSH,
            OUTER_CLOISTER,
            JAIL_1,
            INNER_CLOISTER,
            CATACOMBS_2,
            LUT_GHOLEIN,
            DRY_HILLS,
            FAR_OASIS,
            LOST_CITY,
            CANYON_OF_THE_MAGI,
        ] {
            assert!(menu_has_wp(&menu, dt.wp_ids[&level]), "Hell menu missing WP for level {level:#x}");
        }

        // Tour Hell waypoints: verify Hell `nmon` spawns and activate a Healing Well.
        let mut saw_hell_nmon = false;
        let mut healed_at_well = false;
        let mut wells_seen = Vec::new();
        for level in [
            DRY_HILLS,
            FAR_OASIS,
            LOST_CITY,
            CANYON_OF_THE_MAGI,
            COLD_PLAINS,
            STONY_FIELD,
            DARK_WOOD,
            BLACK_MARSH,
            OUTER_CLOISTER,
            JAIL_1,
            INNER_CLOISTER,
            CATACOMBS_2,
        ] {
            let before_monsters: BTreeSet<u32> = seat.monsters.keys().copied().collect();
            let before_objects: BTreeSet<u32> = seat.objects.keys().copied().collect();
            take_waypoint(&mut seat, &mut log, cur_wp, level);

            let pool = &dt.nmon_pools[&level];
            let new_classes: Vec<u16> = seat
                .monsters
                .iter()
                .filter(|(g, _)| !before_monsters.contains(g))
                .map(|(_, m)| m.class)
                .collect();
            if new_classes.iter().any(|c| pool.contains(c)) {
                saw_hell_nmon = true;
            }

            // Look for a newly revealed Healing Well (OperateFn 22) within walking reach.
            if !healed_at_well {
                let candidate = seat
                    .objects
                    .iter()
                    .filter(|(g, obj)| !before_objects.contains(g) && dt.well_classes.contains(&obj.0))
                    .min_by_key(|(_, obj)| distance(seat.position().unwrap_or([0, 0]), obj.1))
                    .map(|(&g, &(class, at))| (g, class, at));
                if let Some((well_guid, well_class, well_at)) = candidate {
                    wells_seen.push((level, well_guid, well_class, well_at, seat.position()));
                    let attr_from = seat.attributes.len();
                    for attempt in 0..200 {
                        if seat.attributes[attr_from..].iter().any(|&(id, val)| {
                            (id == 6 && val > 200 << 8)
                                || (id == 8 && val > 50 << 8)
                                || (id == 10 && val > 40 << 8)
                        }) {
                            healed_at_well = true;
                            break;
                        }
                        if seat.approach(well_at, 4) && attempt % 10 == 0 {
                            let mut interact = vec![0x13];
                            interact.extend_from_slice(&UNIT_OBJECT.to_le_bytes());
                            interact.extend_from_slice(&well_guid.to_le_bytes());
                            seat.send(&interact);
                        }
                        logged_exchange_diff(&mut seat, &mut log);
                    }
                }
            }

            // Open the current level's waypoint for the next jump (or return to town).
            let (next_wp, _) = reach_and_open_waypoint(&mut seat, &mut log, &dt.wp_classes);
            cur_wp = next_wp;
            if saw_hell_nmon && healed_at_well {
                break;
            }
        }
        assert!(saw_hell_nmon, "Hell outdoor levels must spawn Hell nmon monsters");
        assert!(
            healed_at_well,
            "Hell Healing Well must refill damaged HP/Mana/Stamina via ObjectModeApplyWellHealing (wells_seen={wells_seen:?}, attrs={:?})",
            seat.attributes,
        );

        // Return to Hell Lut Gholein (`0x28`) so `.d2s` persists Act II in the Hell act byte.
        take_waypoint(&mut seat, &mut log, cur_wp, LUT_GHOLEIN);

        seat.send(&[0x69]);
        seat.drain_to_end();
        drop(seat);
        drop(server.child.stdin.take());
        server.finish();

        let saved = fs::read(&save_path).unwrap();
        assert_eq!(saved[ACT_BYTE_BASE], 0x00, "Normal act byte inactive");
        assert_eq!(saved[ACT_BYTE_BASE + 1], 0x00, "Nightmare act byte inactive");
        assert_eq!(saved[ACT_BYTE_BASE + 2], 0x81, "Hell act byte updated to Act II");
        assert!(!waypoint_bit_set(&saved, 0, dt.wp_ids[&LUT_GHOLEIN]), "Normal WP bank untouched");
        assert!(!waypoint_bit_set(&saved, 1, dt.wp_ids[&LUT_GHOLEIN]), "Nightmare WP bank untouched");
        assert!(waypoint_bit_set(&saved, 2, dt.wp_ids[&LUT_GHOLEIN]), "Hell Lut Gholein WP persisted");
        let (stats_after, _) = saved_state(&saved, &tables);
        assert!(
            stats_after.get(&6).copied().unwrap_or(0) > 200 << 8
                || stats_after.get(&8).copied().unwrap_or(0) > 50 << 8
                || stats_after.get(&10).copied().unwrap_or(0) > 40 << 8,
            "Hell .d2s stats must retain Well healing refill: {stats_after:?}",
        );
    }
}
