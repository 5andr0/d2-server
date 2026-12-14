//! Realm departures carry the authenticated account alongside the character name.

use super::*;

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn classic_guest_shutdown_names_account_before_player_left() {
    departure(false);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn classic_guest_end_game_names_account_after_player_left() {
    departure(true);
}

fn departure(graceful: bool) {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u32 ^ std::process::id();
    let gsid = nonce.max(1);
    let game_id = 52_000 + ((nonce >> 8) % 3_000) as u16;
    let mut sequence = (nonce.rotate_left(7) & 0xffff_ff00).max(256);
    let queue = format!("realmd:gsq:{gsid:x}");
    let owner_account = format!("Host{nonce:08x}");
    let guest_account = format!("Guest{nonce:08x}");
    let owner = RealmMember { character: ALPHA, account: &owner_account, level: 1 };
    let guest = RealmMember { character: BETA, account: &guest_account, level: 1 };
    let save_key = |m: RealmMember<'_>| format!("realmd:char:{}:{}", m.account, m.character.name);
    let version = |m: RealmMember<'_>| format!("realmd:charver:{}/{}", m.account, m.character.name);
    for (member, stats) in [(owner, ALPHA_STATS), (guest, BETA_STATS)] {
        let mut save = live_save(member.character, stats, &[], &tables);
        let classic_len = save.strip_suffix(b"jfkf\0").expect("expansion tail").len();
        save.truncate(classic_len);
        save[36] &= !0x20;
        finalize_character_save(&mut save);
        redis.seed(&save_key(member), &save);
        redis.seed(&version(member), b"7");
    }

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-realm", "--data-dir"]).arg(data)
        .args(["--listen", "127.0.0.1:0", "--store"]).arg(store.to_string())
        .arg("--gsid").arg(gsid.to_string())
        .arg("--game-id").arg(game_id.to_string())
        .args(["--game-count", "1", "--seats", "2", "--write-saves", "--live-world", "--exit-on-input-end"])
        .arg("--game-seed").arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    await_realm("realm registration", || redis.get(&format!("realmd:gs:{gsid:x}")));
    let mut create = vec![0, 0, 0, 0]; // Normal Classic
    create.extend_from_slice(format!("Exit{nonce:08x}").as_bytes());
    create.extend_from_slice(b"\0\0\0");
    let reply = redis.request(&queue, 0x20, sequence, &create);
    assert_realm_reply(&reply, 0x20, sequence, 0, game_id);

    let mut admit = |member: RealmMember<'_>| {
        sequence += 1;
        let character = member.character;
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(character.name.as_bytes());
        join.push(0);
        join.extend_from_slice(member.account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, sequence, &join);
        assert_realm_reply(&reply, 0x21, sequence, 0, game_id);
        let mut wire = connect(address, false);
        send_realm_logon(&mut wire, 0, game_id, character.class_id, character.name);
        expect_classic_ready(&mut wire, false);
        send_join_act(&mut wire);
        Seat::new(character.name, wire)
    };
    let mut survivor = admit(owner);
    until_ready(&mut [&mut survivor]);
    let mut departing = admit(guest);
    until_ready(&mut [&mut survivor, &mut departing]);
    let guest_id = departing.guid.expect("guest assignment");

    // Distinct unsaved bindings make both the terminal save and the survivor checkpoint observable.
    for (seat, skill) in [(&mut survivor, 40), (&mut departing, 103)] {
        seat.send(&ClientMessage::BindHotkey(c2s::BindHotkey {
            skill, left: false, hotkey: 0, item_id: u32::MAX,
        }).encode());
    }
    for _ in 0..3 {
        exchange(&mut [&mut survivor, &mut departing]);
    }
    assert!(survivor.joined.contains_key(&guest_id));
    for member in [owner, guest] {
        assert_eq!(redis.get(&version(member)).as_deref(), Some(b"7".as_slice()));
    }
    if graceful {
        leave(&mut departing);
    } else {
        departing.wire.get_ref().shutdown(std::net::Shutdown::Both).unwrap();
    }

    // Forced disconnects announce before roster cleanup. A voluntary leave
    // announces after cleanup. Both precede removal from the visible room.
    let mut order = Vec::new();
    let mut events = Vec::new();
    let deadline = Instant::now() + SOCKET_TIMEOUT;
    loop {
        assert!(Instant::now() < deadline, "missing guest removal, order {order:02x?}");
        let frame = next_frame(&mut survivor.wire).expect("survivor disconnected");
        match ServerMessage::decode(&frame) {
            Ok(ServerMessage::GameEvent(event)) if matches!(event.event_type, 0 | 1 | 3) => {
                order.push(0x5a);
                events.push((event.event_type, event.payload));
            }
            Ok(ServerMessage::PlayerLeft(left)) if left.unit_id == guest_id => order.push(0x5c),
            Ok(ServerMessage::RemoveUnit(unit)) if unit.unit_type == 0 && unit.unit_id == guest_id => break,
            _ => {}
        }
    }
    let changes = [(1, 1, owner), (1, 2, guest), (2, 1, guest), (2, 0, owner)];
    assert_realm_membership(&mut redis, game_id, &changes[..3], false);
    for (member, skill) in [(owner, 40u32), (guest, 103u32)] {
        assert_eq!(redis.get(&version(member)).as_deref(), Some(b"8".as_slice()));
        let saved = redis.get(&save_key(member)).unwrap();
        assert_eq!(SaveHeader::parse(&saved).unwrap().name, member.character.name.as_bytes());
        assert_eq!(&saved[0x38..0x3c], &skill.to_le_bytes());
    }
    leave(&mut survivor);
    assert_realm_membership(&mut redis, game_id, &changes, true);
    stop(server, "classic departure");

    assert_eq!(order, if graceful { [0x5c, 0x5a] } else { [0x5a, 0x5c] });
    assert_eq!(events.len(), 1, "guest departure events {events:02x?}");
    let (kind, payload) = &events[0];
    assert_eq!(*kind, if graceful { 3 } else { 0 });
    let field = |name: &str| {
        let mut bytes = [0; 16];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        bytes
    };
    assert_eq!(payload[6..22], field(guest.character.name));
    assert_eq!(payload[22..38], field(guest.account));
}
