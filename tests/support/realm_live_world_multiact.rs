//! Two players form a party in Act I. Alpha stays active there while Beta
//! travels with Warriv to Lut Gholein and visits Dry Hills and Kurast Docks.
//! Alpha sees Beta leave but receives no act loads or rooms from Acts II or III.
//! After both reach Lut Gholein, they must see each other move and share the
//! same NPCs without position jumps.

use super::*;

pub(super) const MULTI_ALPHA: CharacterFixture = CharacterFixture {
    name: "MultiAlpha",
    ..PRIMARY_CHARACTER
};
pub(super) const MULTI_BETA: CharacterFixture = CharacterFixture {
    name: "MultiBeta",
    ..SECONDARY_CHARACTER
};

pub(super) const QUEST_RECORD: usize = 345;
pub(super) const QUEST_ANDARIEL: usize = 6;
const QUEST_TOMBS: usize = 14;
const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_NORMAL_SIG: usize = 641;
pub(super) const WAYPOINT_NORMAL_BITS: usize = 643;

const WARRIV_ACT1: u16 = 0x9b;
const WARRIV_ACT2: u16 = 0xaf;

pub(super) const ROGUE_ENCAMPMENT: u8 = 0x01;
const BLOOD_MOOR: u8 = 0x02;
pub(super) const LUT_GHOLEIN: u8 = 0x28;
const DRY_HILLS: u8 = 0x2a;
const KURAST_DOCKTOWN: u8 = 0x4b;

const SOUND_WAYPOINT_REFUSED: u16 = 0x13;
const MULTI_BUDGET: u32 = 350;

/// Open-cell route from Lut Gholein's start (`[5153, 5203]`) to Lut Gholein's waypoint
/// (`[5069, 5084]`) on `COMMITTED_MAP_SEED`.
const LUT_GHOLEIN_WAYPOINT_ROUTE: &[[u16; 2]] = &[
    [5145, 5203], [5145, 5195], [5139, 5193], [5131, 5193], [5123, 5193], [5115, 5193],
    [5110, 5190], [5102, 5190], [5094, 5190], [5090, 5186], [5090, 5178], [5090, 5170],
    [5090, 5162], [5090, 5154], [5090, 5146], [5090, 5138], [5087, 5133], [5084, 5128],
    [5084, 5120], [5084, 5112], [5084, 5104], [5081, 5099], [5074, 5098], [5071, 5093],
    [5071, 5086],
];

pub(super) fn multiact_tables(data: &Path) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let level_count = u32::from_le_bytes(levels_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_ids = BTreeMap::new();
    for level in [ROGUE_ENCAMPMENT, LUT_GHOLEIN, DRY_HILLS, KURAST_DOCKTOWN] {
        assert!(usize::from(level) < level_count, "levels.bin missing level {level:#x}");
        let id = levels_bytes[4 + usize::from(level) * 0x220 + 0xe4];
        assert_ne!(id, 0xff, "level {level:#x} has no waypoint in levels.bin");
        wp_ids.insert(level, id);
    }
    let objects_bytes = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let obj_count = u32::from_le_bytes(objects_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_classes = BTreeSet::new();
    for class in 0..obj_count {
        if objects_bytes[4 + class * 0x1c0 + 0x1b3] == 23 {
            wp_classes.insert(class as u16);
        }
    }
    assert!(!wp_classes.is_empty(), "objects.bin has no waypoint classes");
    (wp_ids, wp_classes)
}

fn logged_pair_exchange(a: &mut Seat, a_log: &mut Vec<Vec<u8>>, b: &mut Seat, b_log: &mut Vec<Vec<u8>>) {
    a.ping_sent = Instant::now();
    b.ping_sent = Instant::now();
    a.send(&ADMISSION_PING);
    b.send(&ADMISSION_PING);
    for (seat, log) in [(a, a_log), (b, b_log)] {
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
}

fn npc_command(opcode: u8, guid: u32) -> Vec<u8> {
    let mut packet = vec![opcode];
    packet.extend_from_slice(&UNIT_MONSTER.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

fn reach_npc_pair(
    actor: &mut Seat,
    actor_log: &mut Vec<Vec<u8>>,
    other: &mut Seat,
    other_log: &mut Vec<Vec<u8>>,
    class: u16,
    excluded: &BTreeSet<u32>,
) -> u32 {
    for _ in 0..MULTI_BUDGET {
        let npc = actor
            .monsters
            .iter()
            .find(|(guid, m)| m.class == class && m.alive && !excluded.contains(guid))
            .map(|(&guid, m)| (guid, m.at));
        if let Some((guid, at)) = npc
            && actor.approach(at, 3)
        {
            return guid;
        }
        logged_pair_exchange(actor, actor_log, other, other_log);
    }
    panic!(
        "{}: NPC {class:#x} not reached: {:?}: {}",
        actor.name,
        actor.monsters.values().map(|m| (m.class, m.at)).collect::<Vec<_>>(),
        actor.summary()
    );
}

fn talk_pair(
    actor: &mut Seat,
    actor_log: &mut Vec<Vec<u8>>,
    other: &mut Seat,
    other_log: &mut Vec<Vec<u8>>,
    npc: u32,
) {
    let infos = actor.npc_infos.len();
    for attempt in 0..MULTI_BUDGET {
        if actor.npc_infos[infos..].iter().any(|&(_, guid, _)| guid == npc) {
            actor.send(&npc_command(0x2F, npc));
            logged_pair_exchange(actor, actor_log, other, other_log);
            return;
        }
        if attempt % 12 == 0 {
            if let Some(at) = actor.monsters.get(&npc).map(|m| m.at) {
                actor.approach(at, 3);
            }
            actor.send(&npc_command(0x13, npc));
        }
        logged_pair_exchange(actor, actor_log, other, other_log);
    }
    panic!("{}: no 0x27 from {npc}: {}", actor.name, actor.summary());
}

fn wait_for_act_load_pair(
    actor: &mut Seat,
    actor_log: &mut Vec<Vec<u8>>,
    other: &mut Seat,
    other_log: &mut Vec<Vec<u8>>,
    from: usize,
) -> (usize, usize) {
    actor.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    other.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    let mut loaded = None;
    for _ in 0..MULTI_BUDGET {
        logged_pair_exchange(actor, actor_log, other, other_log);
        let load = actor_log[from..].iter().position(|f| f[0] == 0x03).map(|at| from + at);
        if let Some(load) = load
            && let Some(ready) = actor_log[load..].iter().position(|f| f.as_slice() == [0x04])
        {
            loaded = Some((load, load + ready));
            break;
        }
    }
    actor.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    other.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let ops: Vec<u8> = actor_log[from..].iter().map(|f| f[0]).collect();
    loaded.unwrap_or_else(|| panic!("{}: no 0x03 + 0x04 after warp: {ops:02x?}: {}", actor.name, actor.summary()))
}

fn walk_route_single_in_pair(
    actor: &mut Seat,
    actor_log: &mut Vec<Vec<u8>>,
    other: &mut Seat,
    other_log: &mut Vec<Vec<u8>>,
    route: &[[u16; 2]],
) {
    for (leg_idx, &point) in route.iter().enumerate() {
        let target = cell(point);
        let mut reached = false;
        for _ in 0..MULTI_BUDGET {
            if actor.approach(target, 2) {
                reached = true;
                break;
            }
            logged_pair_exchange(actor, actor_log, other, other_log);
        }
        assert!(reached, "{}: route leg {leg_idx} {target:?} not reached: {}", actor.name, actor.summary());
    }
}

fn open_waypoint_pair(
    actor: &mut Seat,
    actor_log: &mut Vec<Vec<u8>>,
    other: &mut Seat,
    other_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
) -> (u32, Vec<u8>) {
    let from = actor_log.len();
    for attempt in 0..MULTI_BUDGET {
        if let Some(menu) = actor_log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            let guid = u32::from_le_bytes(menu[1..5].try_into().unwrap());
            return (guid, menu.clone());
        }
        let pos = actor.position().expect("placed");
        let wp = actor
            .objects
            .iter()
            .filter(|(_, (class, _))| wp_classes.contains(class))
            .min_by_key(|(_, (_, at))| distance(pos, *at))
            .map(|(&guid, &(_, at))| (guid, at));
        if let Some((guid, at)) = wp
            && actor.approach(at, 4)
            && attempt % 10 == 0
        {
            let mut interact = vec![0x13];
            interact.extend_from_slice(&UNIT_OBJECT.to_le_bytes());
            interact.extend_from_slice(&guid.to_le_bytes());
            actor.send(&interact);
        }
        logged_pair_exchange(actor, actor_log, other, other_log);
    }
    panic!("{}: no 0x63 waypoint menu: objects {:?}, {}", actor.name, actor.objects, actor.summary());
}

fn take_same_act_waypoint_pair(
    actor: &mut Seat,
    actor_log: &mut Vec<Vec<u8>>,
    other: &mut Seat,
    other_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
) -> Vec<u8> {
    let guid_self = actor.guid.expect("actor guid");
    for _retry in 0..16 {
        let (wp_guid, menu) = open_waypoint_pair(actor, actor_log, other, other_log, wp_classes);
        let from = actor_log.len();
        let sounds_before = actor.sounds.len();
        let mut cmd = vec![0x49];
        cmd.extend_from_slice(&wp_guid.to_le_bytes());
        cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
        actor.send(&cmd);
        let mut refused = false;
        for _ in 0..MULTI_BUDGET {
            logged_pair_exchange(actor, actor_log, other, other_log);
            if actor.sounds[sounds_before..].iter().any(|&s| s == (guid_self, SOUND_WAYPOINT_REFUSED)) {
                refused = true;
                break;
            }
            let has_area = actor_log[from..].iter().any(|f| {
                matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(room)) if room.area == dest)
            });
            let has_reassign = actor_log[from..].iter().any(|f| {
                matches!(
                    ServerMessage::decode(f),
                    Ok(ServerMessage::Reassign(r)) if r.unit_type == 0 && r.unit_id == guid_self && r.reassign == 1
                )
            });
            if has_area && has_reassign {
                return menu;
            }
        }
        if refused {
            for _ in 0..30 {
                logged_pair_exchange(actor, actor_log, other, other_log);
            }
            continue;
        }
        let ops: Vec<u8> = actor_log[from..].iter().map(|f| f[0]).collect();
        panic!("{}: 0x49 to level {dest:#x} did not arrive: {ops:02x?}: {}", actor.name, actor.summary());
    }
    panic!("{}: 0x49 to level {dest:#x} kept hitting hostile delay: {}", actor.name, actor.summary());
}

fn take_cross_act_waypoint_pair(
    actor: &mut Seat,
    actor_log: &mut Vec<Vec<u8>>,
    other: &mut Seat,
    other_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
) -> (usize, usize) {
    let guid_self = actor.guid.expect("actor guid");
    for _retry in 0..16 {
        let (wp_guid, _) = open_waypoint_pair(actor, actor_log, other, other_log, wp_classes);
        let from = actor_log.len();
        let sounds_before = actor.sounds.len();
        let mut cmd = vec![0x49];
        cmd.extend_from_slice(&wp_guid.to_le_bytes());
        cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
        actor.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
        other.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
        actor.send(&cmd);
        let mut refused = false;
        let mut loaded = None;
        for _ in 0..MULTI_BUDGET {
            logged_pair_exchange(actor, actor_log, other, other_log);
            if actor.sounds[sounds_before..].iter().any(|&s| s == (guid_self, SOUND_WAYPOINT_REFUSED)) {
                refused = true;
                break;
            }
            let load = actor_log[from..].iter().position(|f| f[0] == 0x03).map(|at| from + at);
            if let Some(load) = load
                && let Some(ready) = actor_log[load..].iter().position(|f| f.as_slice() == [0x04])
            {
                loaded = Some((load, load + ready));
                break;
            }
        }
        actor.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        other.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        if let Some(pair) = loaded {
            return pair;
        }
        if refused {
            for _ in 0..30 {
                logged_pair_exchange(actor, actor_log, other, other_log);
            }
            continue;
        }
        let ops: Vec<u8> = actor_log[from..].iter().map(|f| f[0]).collect();
        panic!("{}: cross-act 0x49 to level {dest:#x} did not load: {ops:02x?}: {}", actor.name, actor.summary());
    }
    panic!("{}: cross-act 0x49 to level {dest:#x} kept hitting hostile delay: {}", actor.name, actor.summary());
}

fn menu_has_waypoint(menu: &[u8], id: u8) -> bool {
    menu.len() == 21 && menu[0] == 0x63 && menu[5..7] == [0x02, 0x01] && (menu[7 + usize::from(id / 8)] & (1 << (id % 8))) != 0
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_concurrent_multi_act_hosting() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = multiact_tables(data_path);
    let dir = tempfile::tempdir().unwrap();
    let alpha_path = dir.path().join("MultiAlpha.d2s");
    let beta_path = dir.path().join("MultiBeta.d2s");
    let (alpha_save, beta_save) = multi_act_saves(&tables, &wp_ids);
    fs::write(&alpha_path, alpha_save).unwrap();
    fs::write(&beta_path, beta_save).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&alpha_path)
        .arg("--peer-save")
        .arg(&beta_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);

    let mut alpha = Seat::new(MULTI_ALPHA.name, ready_saved_character(address, false, false, MULTI_ALPHA));
    let mut beta = Seat::new(MULTI_BETA.name, ready_saved_character(address, false, false, MULTI_BETA));
    send_join_act(&mut alpha.wire);
    send_join_act(&mut beta.wire);
    until_ready(&mut [&mut alpha, &mut beta]);
    let fails = play_multi_act(&mut alpha, &mut beta, &wp_ids, &wp_classes);

    leave(&mut beta);
    leave(&mut alpha);
    stop(server, "multiact");
    assert!(fails.is_empty(), "{fails:#?}");
}

/// The saves of [`play_multi_act`]: Alpha past Andariel; Beta past Andariel and the Seven Tombs
/// with the Dry Hills and Kurast Docks waypoints, Lut Gholein's left for Warriv to enable.
pub(super) fn multi_act_saves(tables: &ItemSaveTables, wp_ids: &BTreeMap<u8, u8>) -> (Vec<u8>, Vec<u8>) {
    let mut alpha_save = live_save(MULTI_ALPHA, ALPHA_STATS, &[], tables);
    alpha_save[QUEST_RECORD + 2 * QUEST_ANDARIEL] |= 1;
    finalize_character_save(&mut alpha_save);

    let mut beta_save = live_save(MULTI_BETA, ALPHA_STATS, &[], tables);
    beta_save[QUEST_RECORD + 2 * QUEST_ANDARIEL] |= 1;
    beta_save[QUEST_RECORD + 2 * QUEST_TOMBS] |= 1;
    assert_eq!(&beta_save[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    assert_eq!(&beta_save[WAYPOINT_NORMAL_SIG..WAYPOINT_NORMAL_SIG + 2], &[0x02, 0x01]);
    // Pre-enable Dry Hills and Kurast Docks on Beta, leaving Lut Gholein unset so Warriv enables it.
    for level in [DRY_HILLS, KURAST_DOCKTOWN] {
        let id = wp_ids[&level];
        beta_save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut beta_save);
    (alpha_save, beta_save)
}

/// Steps 1 to 4 with both players ready in the Rogue Encampment; returns the failures. Both end
/// in Lut Gholein.
pub(super) fn play_multi_act(
    alpha: &mut Seat,
    beta: &mut Seat,
    wp_ids: &BTreeMap<u8, u8>,
    wp_classes: &BTreeSet<u16>,
) -> Vec<String> {
    let (mut alpha, mut beta) = (alpha, beta);
    // 1. Both Alpha and Beta are in Act I Rogue Encampment and see each other.
    let alpha_guid = alpha.guid.expect("alpha guid");
    let beta_guid = beta.guid.expect("beta guid");
    let mut alpha_log = Vec::new();
    let mut beta_log = Vec::new();
    let mut fails = Vec::new();

    if !alpha.areas.contains(&ROGUE_ENCAMPMENT) || !beta.areas.contains(&ROGUE_ENCAMPMENT) {
        fails.push(format!("initial Act I areas: alpha={:?}, beta={:?}", alpha.areas, beta.areas));
    }
    // Form a party across Alpha and Beta (0x5E invite + accept) and verify 0x8B party status.
    let party_from = alpha_log.len();
    let mut invite = vec![0x5E, 6];
    invite.extend_from_slice(&beta_guid.to_le_bytes());
    alpha.send(&invite);
    for _ in 0..4 {
        logged_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log);
    }
    let mut accept = vec![0x5E, 8];
    accept.extend_from_slice(&alpha_guid.to_le_bytes());
    beta.send(&accept);
    for _ in 0..4 {
        logged_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log);
    }
    let party_joined = alpha_log[party_from..].iter().any(|f| f.first() == Some(&0x8B));
    if !party_joined {
        fails.push("party invite/accept did not produce 0x8B party status".into());
    }

    // 2. Beta travels Act I -> Act II Lut Gholein via Warriv while Alpha stays in Act I!
    let none = BTreeSet::new();
    let warriv1 = reach_npc_pair(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, WARRIV_ACT1, &none);
    talk_pair(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, warriv1);
    let act1_beta_units: BTreeSet<u32> = beta.monsters.keys().copied().collect();
    let alpha_before_a2 = alpha_log.len();
    let alpha_removed_before = alpha.players_removed.len();
    let beta_from_a2 = beta_log.len();

    choose_npc_travel(beta, warriv1, LUT_GHOLEIN);
    let (load_a2, ready_a2) = wait_for_act_load_pair(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, beta_from_a2);

    match ServerMessage::decode(&beta_log[load_a2]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 1 && act.town_area == u16::from(LUT_GHOLEIN) => {}
        other => fails.push(format!("Beta Act II 0x03 mismatch: {other:?}")),
    }
    let a2_reveals: Vec<u8> = beta_log[load_a2..ready_a2]
        .iter()
        .filter_map(|f| match ServerMessage::decode(f) {
            Ok(ServerMessage::RoomAdd(room)) => Some(room.area),
            _ => None,
        })
        .collect();
    if a2_reveals.first() != Some(&LUT_GHOLEIN) {
        fails.push(format!("Beta Act II first reveal not Lut Gholein: {a2_reveals:02x?}"));
    }
    if !alpha.players_removed[alpha_removed_before..].contains(&beta_guid) {
        fails.push(format!("Alpha did not receive 0x0A for Beta leaving Act I: {:?}", &alpha.players_removed[alpha_removed_before..]));
    }
    // Clear Beta's Act II cutscene flag.
    beta.send(&[0x48]);
    logged_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log);

    // Alpha walks in Act I (towards the Blood Moor exit and back) while Beta reaches Warriv2 & Lut Gholein waypoint!
    let alpha_start = alpha.position().expect("alpha pos");
    let act1_walk_legs: Vec<[u16; 2]> = LIVE_ROUTE.iter().take(6).copied().collect();
    walk_route_single_in_pair(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, &act1_walk_legs);
    let alpha_after_walk = alpha.position().expect("alpha pos after walk");
    if alpha_after_walk == alpha_start {
        fails.push(format!("Alpha did not move in Act I while Beta was in Act II: {alpha_start:?}"));
    }
    // Confirm Beta sees Act II NPCs (Warriv2 0xaf), walks to Lut Gholein waypoint, and takes 0x49 to Dry Hills & back!
    let warriv2 = reach_npc_pair(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, WARRIV_ACT2, &act1_beta_units);
    talk_pair(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, warriv2);
    beta.send(&npc_command(0x30, warriv2));
    logged_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log);

    walk_route_single_in_pair(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, LUT_GHOLEIN_WAYPOINT_ROUTE);
    let lut_menu = take_same_act_waypoint_pair(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, &wp_classes, DRY_HILLS);
    for level in [LUT_GHOLEIN, DRY_HILLS, KURAST_DOCKTOWN] {
        let id = wp_ids[&level];
        if !menu_has_waypoint(&lut_menu, id) {
            fails.push(format!("Beta Lut Gholein 0x63 missing level {level:#x} (wp {id})"));
        }
    }
    take_same_act_waypoint_pair(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, &wp_classes, LUT_GHOLEIN);

    // 3. Beta travels onward to Act III Kurast Docks via cross-act 0x49 while Alpha is STILL in Act I!
    let (load_a3, ready_a3) = take_cross_act_waypoint_pair(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, &wp_classes, KURAST_DOCKTOWN);
    match ServerMessage::decode(&beta_log[load_a3]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 2 && act.town_area == u16::from(KURAST_DOCKTOWN) => {}
        other => fails.push(format!("Beta Act III 0x03 mismatch: {other:?}")),
    }
    let a3_reveals: Vec<u8> = beta_log[load_a3..ready_a3]
        .iter()
        .filter_map(|f| match ServerMessage::decode(f) {
            Ok(ServerMessage::RoomAdd(room)) => Some(room.area),
            _ => None,
        })
        .collect();
    if a3_reveals.first() != Some(&KURAST_DOCKTOWN) {
        fails.push(format!("Beta Act III first reveal not Kurast Docks: {a3_reveals:02x?}"));
    }
    beta.send(&[0x48]);
    logged_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log);

    // Assert Alpha received ZERO LoadAct or Act II/III RoomAdd packets throughout Beta's Act II + Act III tour!
    if alpha_log[alpha_before_a2..].iter().any(|f| f[0] == 0x03) {
        fails.push("Alpha unexpectedly received 0x03 LoadAct while remaining in Act I".into());
    }
    let alpha_foreign_rooms: Vec<u8> = alpha_log[alpha_before_a2..]
        .iter()
        .filter_map(|f| match ServerMessage::decode(f) {
            Ok(ServerMessage::RoomAdd(room)) if room.area != ROGUE_ENCAMPMENT && room.area != BLOOD_MOOR => Some(room.area),
            _ => None,
        })
        .collect();
    if !alpha_foreign_rooms.is_empty() {
        fails.push(format!("Alpha received foreign-act 0x07 rooms while in Act I: {alpha_foreign_rooms:02x?}"));
    }
    eprintln!(
        "multiact: Alpha stayed undisturbed in Act I ({:?}) while Beta toured Act II ({:?}) and Act III ({:?})",
        alpha.areas, a2_reveals, a3_reveals
    );

    // 4. Beta returns from Act III Kurast Docks to Act II Lut Gholein via cross-act 0x49, walks
    //    back to the Lut Gholein arrival square, and Alpha follows via Warriv1 (0x9b) -> reunion!
    let (load_back, _) = take_cross_act_waypoint_pair(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, &wp_classes, LUT_GHOLEIN);
    match ServerMessage::decode(&beta_log[load_back]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 1 && act.town_area == u16::from(LUT_GHOLEIN) => {}
        other => fails.push(format!("Beta return to Act II 0x03 mismatch: {other:?}")),
    }
    beta.send(&[0x48]);
    logged_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log);
    // Skip the final `[5071, 5086]` leg (across the waypoint pedestal from spawn `[5068, 5083]`)
    // and return to the Lut Gholein start `[5153, 5203]` where Warriv1 lands Alpha.
    let mut lut_return_legs: Vec<[u16; 2]> = LUT_GHOLEIN_WAYPOINT_ROUTE[..LUT_GHOLEIN_WAYPOINT_ROUTE.len() - 1].to_vec();
    lut_return_legs.reverse();
    lut_return_legs.push([5153, 5203]);
    walk_route_single_in_pair(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, &lut_return_legs);

    // Walk Alpha back to Rogue Encampment start beside Warriv1 and warp Alpha to Act II Lut Gholein.
    let mut return_legs = act1_walk_legs.clone();
    return_legs.reverse();
    return_legs.push([alpha_start[0] as u16, alpha_start[1] as u16]);
    walk_route_single_in_pair(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, &return_legs);
    let alpha_warriv = reach_npc_pair(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, WARRIV_ACT1, &none);
    talk_pair(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, alpha_warriv);

    let alpha_creates_before = alpha.player_creates.len();
    let beta_creates_before = beta.player_creates.len();
    let alpha_from_a2 = alpha_log.len();
    choose_npc_travel(alpha, alpha_warriv, LUT_GHOLEIN);
    let (alpha_load_a2, _) = wait_for_act_load_pair(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, alpha_from_a2);
    match ServerMessage::decode(&alpha_log[alpha_load_a2]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 1 && act.town_area == u16::from(LUT_GHOLEIN) => {}
        other => fails.push(format!("Alpha Act II reunion 0x03 mismatch: {other:?}")),
    }
    alpha.send(&[0x48]);
    for _ in 0..16 {
        logged_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log);
    }

    if !alpha.player_creates[alpha_creates_before..].contains(&beta_guid) {
        fails.push(format!("Alpha did not receive 0x59 for Beta on Lut Gholein reunion: {:?}", &alpha.player_creates[alpha_creates_before..]));
    }
    if !beta.player_creates[beta_creates_before..].contains(&alpha_guid) {
        fails.push(format!("Beta did not receive 0x59 for Alpha on Lut Gholein reunion: {:?}", &beta.player_creates[beta_creates_before..]));
    }
    // Alpha walks 2 legs inside Lut Gholein and Beta observes Alpha moving!
    let beta_moves_from = beta_log.len();
    walk_route_single_in_pair(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, &LUT_GHOLEIN_WAYPOINT_ROUTE[..2]);
    let beta_saw_alpha_move = beta_log[beta_moves_from..].iter().any(|f| {
        matches!(
            ServerMessage::decode(f),
            Ok(ServerMessage::PlayerMove(m)) if m.unit_id == alpha_guid
        ) || (f.len() >= 6 && (f[0] == 0x0D || f[0] == 0x10) && u32::from_le_bytes(f[2..6].try_into().unwrap()) == alpha_guid)
    });
    if !beta_saw_alpha_move {
        fails.push("Beta did not observe Alpha moving after reunion in Lut Gholein".into());
    }

    alpha.assert_no_jumps("multiact-alpha");
    beta.assert_no_jumps("multiact-beta");
    eprintln!("multiact: Alpha and Beta reunited cleanly in Lut Gholein with 0x59 and live movement");
    fails
}
