//! Two clients check targeted movement, run and walk toggles, overhead chat
//! and cancelling Inferno. A restart verifies hotkeys, NPC introductions and
//! quest flags. Travel with Warriv blocks unequipping until the client
//! acknowledges the cutscene.
//!
//! The open host rejects malformed 0x6C uploads with 0xB4. A valid upload
//! returns in 255-byte 0xB3 chunks on leave.

use super::item_spells::stored;
use super::multiact::LUT_GHOLEIN;
use super::*;

const CMD_ALPHA: CharacterFixture = CharacterFixture {
    name: "CmdAlpha",
    class_id: 1,
    strength: Some(41),
    // Sorceress skills: 0 = Fire Bolt (36), 4 = Frozen Armor (40), 5 = Inferno (41), 12 = Telekinesis (48).
    ranks: &[(0, 5), (4, 3), (5, 3), (12, 7)],
};
const CMD_BETA: CharacterFixture = CharacterFixture {
    name: "CmdBeta",
    ..SECONDARY_CHARACTER
};
const CMD_ALPHA_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 20),
    (2, 25),
    (3, 45),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 200 << 8),
    (9, 200 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, 10),
];

/// Normal quest record offset in `.d2s` (after "Woo!", version, size) and Andariel word index.
const QUEST_RECORD_OFFSET: usize = 345;
const QUEST_DEN_OF_EVIL: usize = 1;
const QUEST_ANDARIEL: usize = 6;
const QUESTSTATE_BOX_GRAYED: u16 = 1 << 12;
/// MonStats rows: Warriv in Act I.
const WARRIV_ACT1: u16 = 0x9b;
const CMD_BUDGET: u32 = 300;
const SAVE_PART: usize = 0xff;

fn logged_exchange(seat: &mut Seat, log: &mut Vec<Vec<u8>>) {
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

fn walk_route_pair(
    a: &mut Seat,
    a_log: &mut Vec<Vec<u8>>,
    b: &mut Seat,
    b_log: &mut Vec<Vec<u8>>,
    route: &[[u16; 2]],
) {
    let mut next = [0_usize; 2];
    let mut spent = [0_u32; 2];
    while next.iter().any(|&i| i < route.len()) {
        for (idx, seat) in [&mut *a, &mut *b].into_iter().enumerate() {
            if next[idx] >= route.len() {
                continue;
            }
            if idx == 1 && next[1] + 2 > next[0] && next[0] < route.len() {
                continue;
            }
            let target = cell(route[next[idx]]);
            spent[idx] += 1;
            if seat.approach(target, 2) {
                next[idx] += 1;
                spent[idx] = 0;
            }
            assert!(spent[idx] < CMD_BUDGET, "route leg {} {target:?} not reached: {}", next[idx], seat.summary());
        }
        logged_pair_exchange(a, a_log, b, b_log);
    }
}

fn reach_npc(seat: &mut Seat, log: &mut Vec<Vec<u8>>, class: u16) -> u32 {
    for _ in 0..CMD_BUDGET {
        let npc = seat
            .monsters
            .iter()
            .find(|(_, m)| m.class == class && m.alive)
            .map(|(&guid, m)| (guid, m.at));
        if let Some((guid, at)) = npc
            && seat.approach(at, 3)
        {
            return guid;
        }
        logged_exchange(seat, log);
    }
    panic!("NPC {class:#x} not reached: {}", seat.summary());
}

fn talk(seat: &mut Seat, log: &mut Vec<Vec<u8>>, npc: u32) {
    let infos = seat.npc_infos.len();
    for attempt in 0..CMD_BUDGET {
        if seat.npc_infos[infos..].iter().any(|&(_, guid, _)| guid == npc) {
            seat.send(&npc_command(0x2F, npc));
            logged_exchange(seat, log);
            return;
        }
        if attempt % 12 == 0 {
            if let Some(at) = seat.monsters.get(&npc).map(|m| m.at) {
                seat.approach(at, 3);
            }
            seat.send(&npc_command(0x13, npc));
        }
        logged_exchange(seat, log);
    }
    panic!("no 0x27 from {npc}: {}", seat.summary());
}

fn upload_frames(save: &[u8]) -> Vec<Vec<u8>> {
    let total = u32::try_from(save.len()).unwrap();
    let full = save.len() / SAVE_PART;
    let mut parts: Vec<&[u8]> = save[..full * SAVE_PART].chunks(SAVE_PART).collect();
    parts.push(&save[full * SAVE_PART..]);
    parts
        .into_iter()
        .map(|data| {
            let mut frame = vec![0x6c, data.len() as u8];
            frame.extend_from_slice(&total.to_le_bytes());
            frame.extend_from_slice(data);
            frame.push(0);
            frame
        })
        .collect()
}

fn receive_save_parts(peer: &mut Inbound<TcpStream>) -> (Vec<u8>, usize, ServerMessage) {
    let mut save = Vec::new();
    let mut total = None;
    let mut parts = 0;
    loop {
        match receive(peer) {
            ServerMessage::SavePart(part) => {
                assert_eq!(part.first_part, u8::from(parts == 0), "first-part flag");
                let size = *total.get_or_insert(part.save_size);
                assert_eq!(part.save_size, size, "every part carries total size");
                let remaining = size as usize - save.len();
                assert_eq!(part.data.len(), remaining.min(SAVE_PART), "0xff-byte parts");
                save.extend_from_slice(&part.data);
                parts += 1;
            }
            other if total.is_none() && !matches!(other, ServerMessage::Motion(ServerMotion::Terminated)) => {
                // Drain any in-flight frame packet (e.g. bootstrap 0x9C or 0x95 vitals) preceding 0xB3.
                continue;
            }
            other => {
                assert_eq!(Some(save.len() as u32), total, "complete save file (followed by {other:?})");
                return (save, parts, other);
            }
        }
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_remaining_player_commands_and_open_host_transport() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let dir = tempfile::tempdir().unwrap();
    let alpha_path = dir.path().join("CmdAlpha.d2s");
    let beta_path = dir.path().join("CmdBeta.d2s");

    // Equip a right-hand axe to test unequipping during a cutscene and a
    // belt scroll for a quick return from the Blood Moor.
    let mut equipped_axe = stored(b"hax ", 0, 0, None, true);
    (equipped_axe.mode, equipped_axe.body_loc, equipped_axe.page) = (MODE_EQUIP, 4, 0);
    // Equipped arm items come last in save order.
    let mut alpha_save = with_npc_intros(
        live_save(CMD_ALPHA, CMD_ALPHA_STATS, &[belt_town_portal_scroll(0), equipped_axe], &tables),
        0x14, // Akara (bit 2 = 0x04) + Kashya (bit 4 = 0x10)
    );
    // Mark Sisters to the Slaughter (Andariel) completed so Warriv offers travel to Lut Gholein.
    alpha_save[QUEST_RECORD_OFFSET + 2 * QUEST_ANDARIEL] |= 1;
    finalize_character_save(&mut alpha_save);
    fs::write(&alpha_path, &alpha_save).unwrap();
    fs::write(&beta_path, live_save(CMD_BETA, ALPHA_STATS, &[], &tables)).unwrap();

    // ---- Phase 1: Live-world 2-client TCP session ----
    let spawn_live = || {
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
        Host::spawn(command)
    };

    let (server, address) = spawn_live();
    let mut alpha = Seat::new(CMD_ALPHA.name, ready_saved_character(address, false, false, CMD_ALPHA));
    send_join_act(&mut alpha.wire);
    until_ready(&mut [&mut alpha]);
    let mut beta = Seat::new(CMD_BETA.name, ready_saved_character(address, false, false, CMD_BETA));
    send_join_act(&mut beta.wire);
    until_ready(&mut [&mut alpha, &mut beta]);
    let alpha_guid = alpha.guid.expect("alpha guid");
    let beta_guid = beta.guid.expect("beta guid");
    let mut a_log = Vec::new();
    let mut b_log = Vec::new();

    // 1. Walk/Run-to-entity (0x02 / 0x04): step Beta slightly away, then Alpha runs to Beta.
    let step_away = cell(LIVE_ROUTE[1]);
    for _ in 0..CMD_BUDGET {
        if beta.approach(step_away, 2) {
            break;
        }
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    let from_b = b_log.len();
    let mut walk_to_beta = vec![0x02];
    walk_to_beta.extend_from_slice(&0u32.to_le_bytes());
    walk_to_beta.extend_from_slice(&beta_guid.to_le_bytes());
    alpha.send(&walk_to_beta);
    for _ in 0..10 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    let toward_beta = |packet: &[u8], mode: u8| matches!(ServerMessage::decode(packet),
        Ok(ServerMessage::Cast(d2_gs::skill_casts::CastPacket::ToTarget {
            unit_type: 0, unit_id, flags, target_type: 0, target_id, ..
        })) if unit_id == alpha_guid && flags == mode && target_id == beta_guid);
    assert!(
        b_log[from_b..].iter().any(|f| toward_beta(f, 0)),
        "Beta must observe 0x10 walk-to-entity for Alpha"
    );
    let from_b = b_log.len();
    let mut run_to_beta = vec![0x04];
    run_to_beta.extend_from_slice(&0u32.to_le_bytes());
    run_to_beta.extend_from_slice(&beta_guid.to_le_bytes());
    alpha.send(&run_to_beta);
    for _ in 0..10 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    assert!(
        b_log[from_b..].iter().any(|f| toward_beta(f, 0x18)),
        "Beta must observe 0x10 run-to-entity for Alpha"
    );

    // 2. Run/walk toggle (0x54 StopRunning -> 0x53 StartRunning) while running to a distant cell.
    let from_b = b_log.len();
    let far = LIVE_ROUTE[3];
    let mut run_loc = vec![0x03];
    run_loc.extend_from_slice(&far[0].to_le_bytes());
    run_loc.extend_from_slice(&far[1].to_le_bytes());
    alpha.send(&run_loc);
    logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    alpha.send(&[0x54]);
    logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    alpha.send(&[0x53]);
    logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    let move_modes: Vec<u8> = b_log[from_b..]
        .iter()
        .filter(|f| f.len() == 16 && f[0] == 0x0f && &f[2..6] == &alpha_guid.to_le_bytes())
        .map(|f| f[6])
        .collect();
    assert!(move_modes.contains(&0x01), "0x54 must broadcast Walk mode 0x01: {move_modes:02x?}");
    assert!(move_modes.contains(&0x17), "0x53 must broadcast Run mode 0x17: {move_modes:02x?}");

    // 3. Overhead message (0x14): both Alpha and Beta receive 0x26 type 5.
    let (from_a, from_b) = (a_log.len(), b_log.len());
    let mut over = vec![0x14, 0, 0];
    over.extend_from_slice(b"hello live\0\0\0");
    alpha.send(&over);
    for _ in 0..4 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }
    let is_overhead = |f: &Vec<u8>| {
        f.len() >= 12
            && f[0] == 0x26
            && f[1] == 5
            && &f[4..8] == &alpha_guid.to_le_bytes()
            && f.windows(10).any(|w| w == b"hello live")
    };
    assert!(a_log[from_a..].iter().any(is_overhead), "Alpha must receive own 0x26 type 5");
    assert!(b_log[from_b..].iter().any(is_overhead), "Beta must observe Alpha's 0x26 type 5");

    // 4. Set a hotkey (0x51) and mark quest 1 complete (0x58).
    let mut set_hk = vec![0x51];
    let raw_slot3_firebolt = (3u32 << 16) | 36u32;
    set_hk.extend_from_slice(&raw_slot3_firebolt.to_le_bytes());
    set_hk.extend_from_slice(&u32::MAX.to_le_bytes());
    alpha.send(&set_hk);
    let mut mark_quest = vec![0x58];
    mark_quest.extend_from_slice(&(QUEST_DEN_OF_EVIL as u16).to_le_bytes());
    alpha.send(&mark_quest);
    logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);

    // 5. Cast Inferno (41) in the Blood Moor, wait for Beta's 0x4D, then cancel with 0x12.
    walk_route_pair(&mut alpha, &mut a_log, &mut beta, &mut b_log, &LIVE_ROUTE[..LIVE_ROUTE_MOOR_FROM + 2]);
    let mut sel_inferno = vec![0x3C];
    sel_inferno.extend_from_slice(&41u16.to_le_bytes());
    sel_inferno.extend_from_slice(&[0x00, 0x00]); // right hand
    sel_inferno.extend_from_slice(&u32::MAX.to_le_bytes());
    alpha.send(&sel_inferno);
    logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);

    let from_b = b_log.len();
    let at = alpha.position().expect("alpha in Blood Moor");
    let mut cast = vec![0x0C];
    cast.extend_from_slice(&((at[0] + 4) as u16).to_le_bytes());
    cast.extend_from_slice(&(at[1] as u16).to_le_bytes());
    alpha.send(&cast);
    let mut inferno_cast_seen = false;
    for _ in 0..12 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
        if b_log[from_b..].iter().any(|f| {
            f.len() == 17
                && f[0] == 0x4D
                && f[1] == 0
                && &f[2..6] == &alpha_guid.to_le_bytes()
                && &f[6..10] == &41u32.to_le_bytes()
        }) {
            inferno_cast_seen = true;
            break;
        }
    }
    assert!(inferno_cast_seen, "Beta must observe Alpha's 0x4D Inferno cast");
    alpha.send(&[0x12]);
    for _ in 0..4 {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
    }

    // Return Alpha to Rogue Encampment via belt Town Portal scroll so Warriv can trigger Act II cutscene.
    let tp_scroll = alpha
        .owned
        .iter()
        .find(|(_, (code, mode))| code == b"tsc " && *mode == ItemMode::InBelt)
        .map(|(&guid, _)| guid)
        .expect("belt town portal scroll");
    let mut use_tp = vec![0x26];
    use_tp.extend_from_slice(&tp_scroll.to_le_bytes());
    use_tp.extend_from_slice(&0u32.to_le_bytes());
    use_tp.extend_from_slice(&0u32.to_le_bytes());
    alpha.send(&use_tp);
    let mut portal_guid = None;
    for _ in 0..PORTAL_BUDGET {
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
        if let Some((&guid, _)) = alpha.objects.iter().find(|(_, (class, _))| *class == TOWN_PORTAL) {
            portal_guid = Some(guid);
            break;
        }
    }
    let portal_guid = portal_guid.expect("town portal spawned");
    let mut enter_tp = vec![0x13];
    enter_tp.extend_from_slice(&UNIT_OBJECT.to_le_bytes());
    enter_tp.extend_from_slice(&portal_guid.to_le_bytes());
    let mut back_in_town = false;
    for attempt in 0..PORTAL_BUDGET {
        if attempt % 10 == 0 {
            if let Some(&(_, p_at)) = alpha.objects.get(&portal_guid) {
                alpha.approach(p_at, 3);
            }
            alpha.send(&enter_tp);
        }
        logged_pair_exchange(&mut alpha, &mut a_log, &mut beta, &mut b_log);
        if alpha.position().is_some_and(|p| p[0] < 4580) {
            back_in_town = true;
            break;
        }
    }
    assert!(back_in_town, "Alpha returned to Rogue Encampment via town portal");
    leave(&mut beta);

    // 6. Cutscene busy gate -> 0x48 CutsceneOver: Warriv travel to Lut Gholein emits 0x61 0x02.
    let warriv = reach_npc(&mut alpha, &mut a_log, WARRIV_ACT1);
    talk(&mut alpha, &mut a_log, warriv);
    let from_cut = a_log.len();
    alpha.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    choose_npc_travel(&mut alpha, warriv, LUT_GHOLEIN);
    let mut loaded = false;
    for _ in 0..CMD_BUDGET {
        logged_exchange(&mut alpha, &mut a_log);
        if let Some(load) = a_log[from_cut..].iter().position(|f| f[0] == 0x03)
            && a_log[from_cut + load..].iter().any(|f| f.as_slice() == [0x04])
        {
            loaded = true;
            break;
        }
    }
    assert!(loaded, "Warriv travel must load Lut Gholein");
    assert!(
        a_log[from_cut..].iter().any(|f| f.as_slice() == [0x61, 0x02]),
        "Warriv Act I->II travel must emit 0x61 0x02 cutscene packet"
    );

    // While cutscene_pending is set, 0x1C (remove body loc 4 hand axe) must be refused.
    let before_refused = a_log.len();
    alpha.send(&[0x1C, 4, 0]);
    for _ in 0..5 {
        logged_exchange(&mut alpha, &mut a_log);
    }
    let has_unequip = |frames: &[Vec<u8>]| {
        frames.iter().any(|f| {
            matches!(ServerMessage::decode(f), Ok(ServerMessage::ItemOwned(item)) if item.action == 8)
        })
    };
    assert!(!has_unequip(&a_log[before_refused..]), "0x1C must be blocked while cutscene_pending is set");

    // Acknowledge the cutscene and clear Akara's introduction bit set by act
    // travel. Retrying the unequip should now succeed.
    alpha.send(&[0x48]);
    let mut reset_intro = vec![0x4D];
    reset_intro.extend_from_slice(&0x94u16.to_le_bytes());
    alpha.send(&reset_intro);
    logged_exchange(&mut alpha, &mut a_log);
    let before_allowed = a_log.len();
    alpha.send(&[0x1C, 4, 0]);
    let mut unequipped = false;
    for _ in 0..10 {
        logged_exchange(&mut alpha, &mut a_log);
        if has_unequip(&a_log[before_allowed..]) {
            unequipped = true;
            break;
        }
    }
    assert!(unequipped, "0x1C must succeed after 0x48 clears cutscene_pending");

    leave(&mut alpha);
    stop(server, "live-world commands phase 1");

    // Verify rewritten alpha.d2s persisted 0x4D, 0x58, and 0x51.
    let saved_bytes = fs::read(&alpha_path).unwrap();
    let intro2_off = STATS_OFFSET - 3 * 8;
    let saved_intro2 = u64::from_le_bytes(saved_bytes[intro2_off..intro2_off + 8].try_into().unwrap());
    assert_eq!(saved_intro2 & 0x04, 0, "0x4D must clear Akara intro2 bit");
    assert_ne!(saved_intro2 & 0x10, 0, "Kashya intro2 bit must remain set");
    let den_word = u16::from_le_bytes(
        saved_bytes[QUEST_RECORD_OFFSET + 2 * QUEST_DEN_OF_EVIL..QUEST_RECORD_OFFSET + 2 * QUEST_DEN_OF_EVIL + 2]
            .try_into()
            .unwrap(),
    );
    assert_ne!(den_word & QUESTSTATE_BOX_GRAYED, 0, "0x58 must persist QuestStateBoxGrayed");

    // ---- Phase 1b: Reload rewritten save & verify 0x7B carries persisted hotkey slot 3 ----
    let (server2, address2) = spawn_live();
    let mut alpha2 = Seat::new(CMD_ALPHA.name, ready_saved_character(address2, false, false, CMD_ALPHA));
    send_join_act(&mut alpha2.wire);
    until_ready(&mut [&mut alpha2]);
    let has_slot3_firebolt = alpha2.trade_frames.iter().any(|f| {
        matches!(
            ServerMessage::decode(f),
            Ok(ServerMessage::SkillHotkey(hk)) if hk.slot == 3 && hk.skill == 36 && hk.hand == 0
        )
    });
    assert!(has_slot3_firebolt, "reloaded 0x7B must restore hotkey slot 3 = Fire Bolt (36)");
    leave(&mut alpha2);
    stop(server2, "live-world commands reload phase");

    // ---- Phase 2: Open-host malformed 0x6C refusal codes & 0xB3 trickle over TCP ----
    let open_path = dir.path().join("open.d2s");
    let valid_save = live_save(CMD_ALPHA, CMD_ALPHA_STATS, &[belt_potion(0)], &tables);
    fs::write(&open_path, &valid_save).unwrap();
    let mut open_cmd = Host::character_command(data_path, &open_path, false, 6);
    open_cmd.arg("--open-host");
    let (open_server, open_addr) = Host::spawn(open_cmd);

    let check_refusal = |mut bad_save: Vec<u8>, expected_code: u32, label: &str| {
        let mut peer = ready_saved_character(open_addr, false, false, CMD_ALPHA);
        for frame in upload_frames(&bad_save) {
            peer.write_all(&frame).unwrap();
        }
        send_join_act(&mut peer);
        assert_eq!(
            receive(&mut peer),
            ServerMessage::SystemError(s2c::SystemError { error_code: expected_code }),
            "malformed 0x6C refusal ({label})"
        );
        let mut rest = Vec::new();
        peer.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty(), "{label}: trailing bytes {rest:02x?}");
        bad_save.clear();
    };

    // 1. Bad magic -> 0x09.
    let mut bad_magic = valid_save.clone();
    bad_magic[0] ^= 0xff;
    check_refusal(bad_magic, 0x09, "bad magic");

    // 2. Bad checksum -> 0x0E.
    let mut bad_crc = valid_save.clone();
    bad_crc[12] ^= 0x01;
    check_refusal(bad_crc, 0x0e, "bad checksum");

    // 3. Wrong character name -> 0x01.
    let mut wrong_name = valid_save.clone();
    wrong_name[20..28].copy_from_slice(b"WrongOne");
    finalize_character_save(&mut wrong_name);
    check_refusal(wrong_name, 0x01, "wrong character name");

    // 4. Classic save uploaded into expansion game -> 0x17.
    let mut classic = valid_save.clone();
    classic[36] &= !0x20;
    finalize_character_save(&mut classic);
    check_refusal(classic, 0x17, "classic save in expansion game");

    // 5. Bad quest section magic -> 0x02.
    let mut bad_woo = valid_save.clone();
    bad_woo[335..339].copy_from_slice(b"XXXX");
    finalize_character_save(&mut bad_woo);
    check_refusal(bad_woo, 0x02, "bad quest magic");

    // 6. Valid 0x6C upload -> join act -> leave -> 0xB3 255-byte chunked save file returned.
    let mut peer = ready_saved_character(open_addr, false, false, CMD_ALPHA);
    for frame in upload_frames(&valid_save) {
        peer.write_all(&frame).unwrap();
    }
    send_join_act(&mut peer);
    peer.write_all(&ADMISSION_PING).unwrap();
    loop {
        if matches!(receive(&mut peer), ServerMessage::Motion(ServerMotion::Pong { .. })) {
            break;
        }
    }
    peer.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode()).unwrap();
    let (returned, parts, next) = receive_save_parts(&mut peer);
    assert_eq!(parts, returned.len().div_ceil(SAVE_PART));
    assert_eq!(next, ServerMessage::Motion(ServerMotion::Terminated));
    assert!(matches!(receive(&mut peer), ServerMessage::UnloadComplete(_)));
    assert!(matches!(receive(&mut peer), ServerMessage::GameExitSuccessful(_)));
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    open_server.finish();
}
