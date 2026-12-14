//! Save transfer over the game connection and to the realm store.
//!
//! Uploads use 0x6C frames with up to 0xff payload bytes, seven bytes of overhead
//! and the total save size in each frame. The host sends no acknowledgement.
//! Joining an open game without a save returns error 0x0E in 0xB4.
//!
//! On leave, the host saves all players, queues state 5, sends 0xB3 parts directly,
//! queues state 6 and sends 0xB0 before flushing. Shutdown sends 0xB0 first, then
//! saves and sends the 0xB3 parts followed by 06.
//!
//! A failed realm write is silent to the client. The host caches the save but
//! keeps the previous realm version for the next changed save.

use super::*;

const SAVE_PART: usize = 0xff;

/// Build the client's 0x6C upload frames for one save.
fn client_upload_frames(save: &[u8]) -> Vec<Vec<u8>> {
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
            // The client never writes the trailing byte; the frame size still counts it.
            frame.push(0);
            frame
        })
        .collect()
}

/// Validate and reassemble consecutive 0xB3 parts, returning the save and the next packet.
fn receive_save_file(peer: &mut Inbound<TcpStream>) -> (Vec<u8>, usize, ServerMessage) {
    let mut save = Vec::new();
    let mut total = None;
    let mut parts = 0;
    loop {
        match receive(peer) {
            ServerMessage::SavePart(part) => {
                assert_eq!(part.first_part, u8::from(parts == 0), "first-part flag");
                let size = *total.get_or_insert(part.save_size);
                assert_eq!(part.save_size, size, "every part carries the total");
                let remaining = size as usize - save.len();
                assert_eq!(part.data.len(), remaining.min(SAVE_PART), "0xff-byte parts");
                save.extend_from_slice(&part.data);
                parts += 1;
            }
            other => {
                assert_eq!(Some(save.len() as u32), total, "the save file is complete");
                return (save, parts, other);
            }
        }
    }
}

/// A save with a carried belt list, larger than two 0xff-byte parts.
fn large_open_host_save(character: CharacterFixture) -> Vec<u8> {
    let stat = |id, value| CharStat { id, param: 0, value };
    let (mut save, _) = character.save_with_stats(
        false,
        SKILL_COUNT,
        &[stat(12, 5), stat(14, 30_000), stat(15, 100_000)],
    );
    save[0x2b] = 5;
    let player_list = save.len() - b"JM\0\0JM\0\0jfkf\0".len();
    save.truncate(player_list);
    save.extend_from_slice(b"JM\x02\0");
    save.extend_from_slice(&TWO_BELT_CELL_1);
    save.extend_from_slice(&TWO_BELT_CELL_0);
    save.extend_from_slice(b"JM\0\0jfkf\0");
    save[0x30..0x34].copy_from_slice(&946_684_800_u32.to_le_bytes());
    save[0xa8] = 0x81;
    finalize_character_save(&mut save);
    save
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn open_host_loads_the_uploaded_save_and_returns_the_save_file_in_parts() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data = Path::new(&data);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("hosted.d2s");
    let character = CharacterFixture {
        ranks: &[(0, 5), (4, 3), (12, 7)],
        ..PRIMARY_CHARACTER
    };
    let configured = large_open_host_save(character);
    fs::write(&input, &configured).unwrap();
    // The upload differs from the configured file: slot 2 binds skill 36 left.
    let mut uploaded = configured.clone();
    set_fixture_hotkey(&mut uploaded, 2, [0x24, 0x80, 0, 0]);
    finalize_character_save(&mut uploaded);
    let uploads = client_upload_frames(&uploaded);
    assert!(uploads.len() >= 3, "{} upload parts", uploads.len());
    assert_eq!(uploads[0].len(), 0x106);
    assert_eq!(
        uploads.last().unwrap().len(),
        uploaded.len() % SAVE_PART + 7
    );
    let upload = |peer: &mut Inbound<TcpStream>| {
        for frame in &uploads {
            peer.write_all(frame).unwrap();
        }
        assert_quiet(peer, "an uploaded save part has no reply");
    };
    let bind = |peer: &mut Inbound<TcpStream>, skill: u16, left: bool, hotkey: u16| {
        bind_hotkeys(
            peer,
            &[c2s::BindHotkey {
                skill,
                left,
                hotkey,
                item_id: u32::MAX,
            }],
        );
        expect_character_pong(peer);
    };
    let edits: &[(usize, [u8; 4])] = &[(2, [0x24, 0x80, 0, 0]), (5, [0x28, 0, 0, 0])];

    let mut command = Host::character_command(data, &input, false, 3);
    command.arg("--open-host");
    let (server, address) = Host::spawn(command);

    // Without an upload the host sees a save size of zero.
    let mut peer = ready_saved_character(address, false, false, character);
    send_join_act(&mut peer);
    assert_eq!(
        receive(&mut peer),
        ServerMessage::SystemError(s2c::SystemError { error_code: 0x0e })
    );
    let mut rest = Vec::new();
    peer.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty(), "{rest:02x?}");

    // Upload, load and an orderly leave: 0xB3 parts, then B0 and the queued 05 06.
    let mut peer = ready_saved_character(address, false, false, character);
    upload(&mut peer);
    send_join_act(&mut peer);
    assert_character_bootstrap_with_hotkeys(&mut peer, character, 1, &[(2, Some((36, 8)))]);
    bind(&mut peer, 40, false, 5);
    let before = SystemTime::now();
    peer.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
        .unwrap();
    let (returned, parts, next) = receive_save_file(&mut peer);
    let after = SystemTime::now();
    assert!(parts >= 3, "{parts} save file parts for {} bytes", returned.len());
    assert_eq!(parts, returned.len().div_ceil(SAVE_PART));
    assert_eq!(next, ServerMessage::Motion(ServerMotion::Terminated));
    assert!(matches!(receive(&mut peer), ServerMessage::UnloadComplete(_)));
    assert!(matches!(
        receive(&mut peer),
        ServerMessage::GameExitSuccessful(_)
    ));
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    assert_terminal_snapshot(&returned, &uploaded, edits, before, after);

    // An upload total of 0x2000 ends the session.
    let mut peer = ready_saved_character(address, false, false, character);
    let mut oversized = vec![0x6c, 4];
    oversized.extend_from_slice(&0x2000_u32.to_le_bytes());
    oversized.extend_from_slice(&[0; 5]);
    peer.write_all(&oversized).unwrap();
    let mut rest = Vec::new();
    match peer.read_to_end(&mut rest) {
        Ok(_) => assert!(rest.is_empty(), "{rest:02x?}"),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
    }
    server.finish();
    assert_eq!(fs::read(&input).unwrap(), configured, "an open host writes no file");

    // Shutdown sends B0, the save in 0xB3 parts, 06, then the final B0.
    let mut command = Host::character_command(data, &input, false, 1);
    command
        .args(["--open-host", "--exit-on-input-end"])
        .stdin(Stdio::piped());
    let (mut server, address) = Host::spawn(command);
    let stop_input = server.child.stdin.take().unwrap();
    let mut peer = ready_saved_character(address, false, false, character);
    upload(&mut peer);
    send_join_act(&mut peer);
    assert_character_bootstrap_with_hotkeys(&mut peer, character, 1, &[(2, Some((36, 8)))]);
    bind(&mut peer, 40, false, 5);
    let before = SystemTime::now();
    drop(stop_input);
    peer.get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    assert_eq!(
        receive(&mut peer),
        ServerMessage::Motion(ServerMotion::Terminated)
    );
    let (stopped, parts, next) = receive_save_file(&mut peer);
    let after = SystemTime::now();
    assert_eq!(parts, stopped.len().div_ceil(SAVE_PART));
    assert!(matches!(next, ServerMessage::GameExitSuccessful(_)));
    let mut rest = Vec::new();
    peer.read_to_end(&mut rest).unwrap();
    assert_eq!(rest, [0xb0]);
    server.finish();
    assert_terminal_snapshot(&stopped, &uploaded, edits, before, after);
    assert_eq!(fs::read(&input).unwrap(), configured, "an open host writes no file");
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_store_failure_keeps_the_fence_and_stores_the_next_changed_save() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let gsid = nonce.max(1);
    let game_id = 62_000 + ((nonce >> 8) % 1_500) as u16;
    let mut sequence = (nonce.rotate_left(11) & 0xffff_ff00).max(256);
    let server_key = format!("realmd:gs:{gsid:x}");
    let queue = format!("realmd:gsq:{gsid:x}");
    assert!(redis.get(&server_key).is_none());
    let survivor_account = format!("Fail{nonce:08x}");
    let departing_account = format!("Gone{nonce:08x}");
    let survivor = RealmMember {
        character: CharacterFixture {
            name: "StoreFailure",
            ranks: &[(0, 5), (4, 3), (12, 7)],
            ..PRIMARY_CHARACTER
        },
        account: &survivor_account,
        level: 41,
    };
    let departing = RealmMember {
        character: CharacterFixture {
            name: "StoreDepart",
            ..SECONDARY_CHARACTER
        },
        account: &departing_account,
        level: 46,
    };
    let keys = |member: RealmMember<'_>| {
        [
            format!("realmd:char:{}:{}", member.account, member.character.name),
            format!(
                "realmd:charver:{}/{}",
                member.account, member.character.name
            ),
        ]
    };
    let [survivor_save, survivor_version] = keys(survivor);
    let [departing_save, departing_version] = keys(departing);
    let survivor_index = format!("realmd:chars:{survivor_account}");
    let survivor_source = survivor.character.realm_save(survivor.level);
    let departing_source = departing.character.realm_save(departing.level);
    redis.seed(&survivor_save, &survivor_source);
    redis.seed(&survivor_version, b"81");
    redis.seed(&departing_save, &departing_source);
    redis.seed(&departing_version, b"92");

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"])
        .arg(&data)
        .arg("--admission-probe")
        .args(["--listen", "127.0.0.1:0", "--store"])
        .arg(store.to_string())
        .arg("--gsid")
        .arg(gsid.to_string())
        .arg("--game-id")
        .arg(game_id.to_string())
        .args(["--seats", "2", "--write-saves", "--huffman"]);
    let (server, address) = Host::spawn(command);
    let mut create = vec![0, 1, 0, 0];
    create.extend_from_slice(format!("Fail{nonce:08x}").as_bytes());
    create.extend_from_slice(b"\0\0\0");
    let reply = redis.request(&queue, 0x20, sequence, &create);
    assert_realm_reply(&reply, 0x20, sequence, 0, game_id);
    sequence += 1;
    let mut admit = |redis: &mut FixtureStore, member: RealmMember<'_>, unit_id| {
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(member.character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(member.account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, sequence, &join);
        assert_realm_reply(&reply, 0x21, sequence, 0, game_id);
        sequence += 1;
        let mut peer = connect(address, true);
        send_realm_logon(
            &mut peer,
            0,
            game_id,
            member.character.class_id,
            member.character.name,
        );
        expect_realm_ready(&mut peer);
        send_join_act(&mut peer);
        assert_character_bootstrap(&mut peer, member.character, unit_id);
        peer
    };
    let bind_and_ping = |peer: &mut Inbound<TcpStream>, hotkey, skill| {
        bind_hotkeys(
            peer,
            &[c2s::BindHotkey {
                skill,
                left: false,
                hotkey,
                item_id: u32::MAX,
            }],
        );
        expect_character_pong(peer);
    };

    let mut alive = admit(&mut redis, survivor, 1);
    let mut leaving = admit(&mut redis, departing, 2);
    bind_and_ping(&mut alive, 4, 40);
    bind_and_ping(&mut leaving, 8, 103);
    assert_store_snapshot(
        &mut redis,
        &survivor_save,
        &survivor_source,
        &survivor_version,
        Some(b"81"),
    );

    // The survivor's index key of the wrong type makes the fenced script fail after its
    // revision and blob checks, before any write: the store does not answer the save.
    redis.seed(&survivor_index, b"not a set");
    let history_mark = redis.history_len();
    // A loaded peer's expiry saves it and checkpoints the attached survivor.
    expect_character_pong(&mut leaving);
    leaving
        .write_all(&ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}).encode())
        .unwrap();
    assert_eq!(
        receive(&mut leaving),
        ServerMessage::Motion(ServerMotion::Terminated)
    );
    assert_eq!(leaving.read(&mut [0]).unwrap(), 0);
    redis.wait_history(history_mark, SOCKET_TIMEOUT, |history| {
        history.iter().any(|cmd| {
            cmd.args.first().map(Vec::as_slice) == Some(b"EVAL")
                && cmd.args.get(1).map(Vec::as_slice) == Some(test_store::SAVE_CHARACTER_SCRIPT)
                && cmd.args.get(5).map(Vec::as_slice) == Some(survivor_index.as_bytes())
                && cmd.error == Some("invalid character save index type")
        })
    });
    await_realm("departing peer terminal save", || {
        (redis.get(&departing_version).as_deref() == Some(b"93".as_slice())).then_some(())
    });
    assert_store_snapshot(
        &mut redis,
        &survivor_save,
        &survivor_source,
        &survivor_version,
        Some(b"81"),
    );
    assert_eq!(
        redis.call(&[b"DEL", survivor_index.as_bytes()]),
        StoreReply::Number(1)
    );

    // The client was told nothing. The next changed save is delivered at the old fence.
    expect_character_pong(&mut alive);
    bind_and_ping(&mut alive, 5, 36);
    let before = SystemTime::now();
    leave_character(&mut alive);
    let saved = await_realm("survivor terminal save at the old fence", || {
        (redis.get(&survivor_version).as_deref() == Some(b"82".as_slice()))
            .then(|| redis.get(&survivor_save).unwrap())
    });
    assert_realm_snapshot(
        &saved,
        &survivor_source,
        &[(4, [40, 0, 0, 0]), (5, [36, 0, 0, 0])],
        before,
        SystemTime::now(),
    );
    assert_eq!(
        redis.call(&[
            b"SISMEMBER",
            survivor_index.as_bytes(),
            survivor.character.name.as_bytes()
        ]),
        StoreReply::Number(1)
    );
    // The departure still released the character: its LEAVE precedes the game's close.
    let events = await_realm("survivor LEAVE and game close", || {
        let events = realm_game_events(&mut redis, game_id);
        events
            .last()
            .is_some_and(|event| event.get(2..4) == Some(&[0x23, 0][..]))
            .then_some(events)
    });
    let leave = &events[events.len() - 2];
    assert_membership_frame(
        leave,
        u32::from_le_bytes(leave[4..8].try_into().unwrap()),
        u32::from(game_id),
        2,
        0,
        Some(survivor),
    );
    drop(server);
}
