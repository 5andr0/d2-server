//! The realm names the creator before either player requests a ticket.

use super::*;
use d2_gs::d2r::TerrorZone;
use d2_server::{data_source::DataSource, quest::{qs, real}, terror_zone::Calendar};

const GUEST: &str = "RealmGuest";
const DISABLED: TerrorZone = TerrorZone { enabled: false, zone_id: 0, expires_at: 0, levels: Vec::new() };

struct Player {
    peer: Inbound<TcpStream>,
    loaded: bool,
    zones: Vec<TerrorZone>,
}

impl Player {
    fn join(address: SocketAddr, profile: d2r::Profile, name: &str) -> Self {
        let mut peer = negotiated(address, profile);
        send_realm_logon(&mut peer, 0, GAME, WARLOCK, name);
        expect_realm_ready(&mut peer);
        send_join_act(&mut peer);
        Self { peer, loaded: false, zones: Vec::new() }
    }

    fn read(&mut self) -> ServerMessage {
        observe_message(&mut self.peer, |zone| self.zones.push(zone))
    }

    fn leave(&mut self) {
        self.peer.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode()).unwrap();
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        while !matches!(self.read(), ServerMessage::GameExitSuccessful(_)) {
            assert!(Instant::now() < deadline, "realm did not complete the leave");
        }
        assert_eq!(self.peer.read(&mut [0]).unwrap(), 0);
    }
}

/// All connected clients step together. The same update can cross different
/// pong boundaries on the two sockets.
fn load(players: &mut [&mut Player], expect_update: bool) {
    let ping = MoveCommand::Ping { tick: 100, delay: 0 }.encode();
    for _ in 0..200 {
        for player in players.iter_mut() {
            player.peer.write_all(&ping).unwrap();
        }
        for player in players.iter_mut() {
            loop {
                match player.read() {
                    ServerMessage::LoadComplete(_) => player.loaded = true,
                    ServerMessage::Motion(ServerMotion::Pong { .. }) => break,
                    _ => {}
                }
            }
        }
        if players.iter().all(|p| p.loaded && !p.zones.is_empty())
            && (!expect_update || players[0].zones.len() >= 2)
        {
            return;
        }
    }
    let observed: Vec<_> = players.iter().map(|p| (p.loaded, &p.zones)).collect();
    panic!("missing realm admission or zone update: {observed:?}");
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

fn check_rotation(zone: &TerrorZone, calendar: &Calendar, start: i64, level: u8) {
    // Admission may straddle a UTC rotation or scheduled break.
    let end = now();
    assert!((start..=end).any(|time| {
        let Some(active) = calendar.active(time, "rotw", 0, false) else {
            return zone == &DISABLED;
        };
        zone.enabled && zone.zone_id == active.levels[0] && zone.expires_at == active.expires_at as u64
            && zone.levels.iter().map(|l| (u32::from(l.level_id), i32::from(l.terror_level)))
                .eq(active.pairs(i32::from(level)))
    }), "unexpected Normal rotation at {start}..={end}: {zone:?}");
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_realm_named_founder_terror_zones() {
    for path in fixture::native_paths() {
        let mut client = FixtureStore::start();
        let store = client.address();
        let (profile, native) = fixture::native_tables(&path);
        assert!(matches!(profile.build, 93847 | 95032));
        let calendar = Calendar::load(&mut DataSource::open_native_d2r(&path).unwrap()).unwrap();
        let mut founder = fixture::initialized_character(NAME, WARLOCK);
        let mut guest = fixture::initialized_character(GUEST, WARLOCK);
        for save in [&mut founder, &mut guest] {
            save.head.quests.records[0].words[usize::from(real::EVE)] = 1 << qs::COMPLETED;
        }
        // Distinct levels expose scaling from the first guest instead of the creator.
        founder.head.header.level = 30;
        for (id, value) in [(12, 30), (13, 6_000_000)] {
            founder.stats.stats.iter_mut().find(|s| s.id == id).unwrap().value = Some(value);
        }
        let seed = |client: &mut FixtureStore, account: &str, save: &D2rSave| {
            let key = format!("realmd:char:{account}:{}", save.name());
            client.seed(&key, &save.encode_native(native.save_tables()).unwrap());
            client.seed(&format!("realmd:charver:{account}/{}", save.name()), b"1");
        };
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u32 ^ std::process::id();
        let mut seq = nonce & 0xffff_fff0;
        for enabled in [true, false] {
            let owner = format!("owner{seq:08x}");
            let other = format!("guest{seq:08x}");
            seed(&mut client, &owner, &founder);
            seed(&mut client, &other, &guest);
            let (mut host, address) = start_with_options(&path, store, &mut client, &["--seats", "2"]);
            create(&mut client, seq, Some((&owner, enabled)));
            offer(&mut client, seq + 1, GUEST, &other);
            let mut first = Player::join(address, profile, GUEST);
            load(&mut [&mut first], false);
            assert_eq!(first.zones, [DISABLED], "eligible guest opened the rotation");

            offer(&mut client, seq + 2, NAME, &owner);
            let start = now();
            let mut creator = Player::join(address, profile, NAME);
            let rotation = calendar.as_ref().filter(|_| enabled);
            load(&mut [&mut first, &mut creator], rotation.is_some());
            if let Some(calendar) = rotation {
                check_rotation(&creator.zones[0], calendar, start, founder.level());
                assert_eq!(first.zones[1], creator.zones[0], "guest missed the founder's selection");
            }
            creator.leave();
            first.leave();
            if rotation.is_none() {
                assert_eq!(creator.zones, [DISABLED]);
                assert_eq!(first.zones, [DISABLED]);
            }
            drop(host.child.stdin.take());
            host.finish();
            seq += 3;
        }

        // A character name is reserved across accounts while attached. Exercise
        // the same name on another account separately from the two-player game.
        for named in [true, false] {
            let owner = format!("owner{seq:08x}");
            let other = format!("guest{seq:08x}");
            if named {
                seed(&mut client, &owner, &founder);
            }
            seed(&mut client, &other, &founder);
            let (mut host, address) = start(&path, store, &mut client);
            create(&mut client, seq, named.then_some((owner.as_str(), true)));
            offer(&mut client, seq + 1, NAME, &other);
            let mut player = Player::join(address, profile, NAME);
            load(&mut [&mut player], false);
            player.leave();
            assert_eq!(player.zones, [DISABLED], "named={named}, no matching founder");
            drop(host.child.stdin.take());
            host.finish();
            seq += 2;
        }
    }
}
