//! A zone is shared across acts, while a monster's status follows its room assignment.

use super::*;
use d2_gs::d2r::{Event as NativeEvent, TerrorZone};
use d2_server::{
    quest::{qs, real},
    terror_zone::Calendar,
};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn zone(client: &mut Client) -> TerrorZone {
    let event = client.expect_native("Terror Zone", SOCKET_TIMEOUT, |e| matches!(e, NativeEvent::TerrorZone(_)));
    let NativeEvent::TerrorZone(zone) = event else { unreachable!() };
    zone
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

fn check_zone(zone: &TerrorZone, calendar: Option<&Calendar>, start: i64, level: u8) {
    check_zone_at_difficulty(zone, calendar, start, level, 0);
}

fn check_zone_at_difficulty(zone: &TerrorZone, calendar: Option<&Calendar>, start: i64, level: u8, difficulty: u8) {
    // Admission may straddle a UTC rotation or a scheduled break.
    let end = now();
    let matches = (start..=end).any(|time| {
        let Some(active) = calendar.and_then(|c| c.active(time, "rotw", difficulty, false)) else {
            return !zone.enabled && zone.zone_id == 0 && zone.expires_at == 0 && zone.levels.is_empty();
        };
        zone.enabled && zone.zone_id == active.levels[0] && zone.expires_at == active.expires_at as u64
            && zone.levels.iter().map(|l| (u32::from(l.level_id), i32::from(l.terror_level)))
                .eq(active.pairs(i32::from(level)))
    });
    assert!(matches, "zone outside the installed rotation for difficulty {difficulty} at {start}..={end}: {zone:?}");
}

fn check_admissions(
    mut creator: Client,
    address: SocketAddr,
    profile: d2r::Profile,
    tables: &dyn SaveTables,
    eligible: bool,
    rotation: Option<&Calendar>,
) {
    let mut founder = character(tables, NAME, CLASS);
    if eligible {
        founder.head.quests.records[0].words[usize::from(real::EVE)] = 1 << qs::COMPLETED;
    }
    creator.upload(&founder.encode_native(tables).unwrap());
    creator.expect_ready(EXPANSION_CLIENT_UPDATE);
    let start = now();
    creator.join_act();
    check_zone(&zone(&mut creator), rotation, start, founder.level());

    // Let the creator's decision take effect before an eligible guest arrives.
    let mut guest = character(tables, "Late", CLASS);
    guest.head.quests.records[0].words[usize::from(real::EVE)] = 1 << qs::COMPLETED;
    let mut late = Client::connect_with_profile("Late", address, Some(profile));
    late.join_with_upload("Late", CLASS, &guest.encode_native(tables).unwrap());
    late.expect_ready(EXPANSION_CLIENT_UPDATE);
    let joined = now();
    late.join_act();
    check_zone(&zone(&mut late), rotation, joined, founder.level());

    for client in [&mut late, &mut creator] {
        client.leave();
        client.expect_save("native leave save", SOCKET_TIMEOUT);
        client.expect_closed("departure");
        if rotation.is_none() {
            assert!(!client.native_events.iter().any(|e| matches!(e, NativeEvent::TerrorZone(_))),
                "{}: unexpected zone update after admission", client.label);
        }
    }
}

#[test]
#[ignore = "requires a full D2R extraction or installation in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_create_terror_zones() {
    for path in native_paths() {
        let (profile, native) = native_tables(&path);
        for (requested, eligible) in [(false, true), (true, false)] {
            eprintln!("native create: terror_zones={requested}, eligible={eligible}");
            let (host, address) = Host::start(&path, &[]);
            let request = native_game("Zone", NAME, CLASS, requested);
            assert_eq!(request.unused_2b, if requested { 1 } else { 0 });
            // Invalid settings must leave the same game and character names available.
            for value in [-1, 2] {
                let mut bad = Client::connect_with_profile("invalid choice", address, Some(profile));
                bad.send(ClientMessage::NewGame(c2s::NewGame { unused_2b: value, ..request.clone() }));
                assert!(bad.expect_closed("invalid Terror Zone choice").is_empty());
            }
            let mut creator = Client::connect_with_profile(NAME, address, Some(profile));
            creator.send(ClientMessage::NewGame(request));
            check_admissions(creator, address, profile, native.save_tables(), eligible, None);
            host.finished();
        }
    }
}

#[test]
#[ignore = "requires a full D2R extraction or installation in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_hosted_terror_zones() {
    for path in native_paths() {
        let (profile, native) = native_tables(&path);
        let calendar = Calendar::load(&mut DataSource::open_native_d2r(&path).unwrap()).unwrap();
        let on = &["--game-name", "Rejoin", "--terror-zones", "on"][..];
        let off = &["--game-name", "Rejoin", "--terror-zones", "off"][..];
        for (args, eligible, rotation) in [
            (HOSTED, true, calendar.as_ref()),
            (on, true, calendar.as_ref()),
            (off, true, None),
            (on, false, None),
        ] {
            eprintln!("native host: {args:?}, eligible={eligible}");
            let (host, address) = Host::start(&path, args);
            let mut creator = Client::connect_with_profile(NAME, address, Some(profile));
            creator.join(NAME, CLASS);
            check_admissions(creator, address, profile, native.save_tables(), eligible, rotation);
            host.finished();
        }
    }
}

struct Control {
    host: Host,
    events: Receiver<Value>,
}

impl Control {
    fn start(path: &Path) -> Self {
        let mut host = Host(Command::new(env!("CARGO_BIN_EXE_d2-server"))
            .args(["serve-control", "--d2r", "--data-dir"])
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn().expect("start native serve-control"));
        let stdout = host.0.stdout.take().unwrap();
        let (sender, events) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(serde_json::from_str(&line).unwrap()).is_err() {
                    break;
                }
            }
        });
        let control = Self { host, events };
        assert_eq!(control.expect("ready")["data"], "d2r-native");
        control
    }

    fn send(&mut self, command: Value) {
        let input = self.host.0.stdin.as_mut().unwrap();
        writeln!(input, "{command}").unwrap();
        input.flush().unwrap();
    }

    fn expect(&self, wanted: &str) -> Value {
        let deadline = Instant::now() + LOAD_TIMEOUT;
        loop {
            let event = self.events.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("waiting for {wanted}: {error}"));
            if event["event"] == wanted {
                return event;
            }
            assert!(matches!(event["event"].as_str(), Some("prepared" | "game" | "player" | "save")),
                "expected {wanted}, got {event}");
        }
    }

    fn listen(&mut self, id: &str, game: Value) -> SocketAddr {
        eprintln!("native serve-control: {id}");
        self.send(json!({"cmd": "host", "id": id, "listen": "127.0.0.1:0", "game": game}));
        let listening = self.expect("listening");
        assert_eq!(listening["id"], id);
        let address: SocketAddr = listening["addr"].as_str().unwrap().parse().unwrap();
        assert!(address.ip().is_loopback());
        address
    }

    fn stop(&mut self, id: &str, clients: &mut [&mut Client], disabled: bool) {
        self.send(json!({"cmd": "stop-host"}));
        for client in clients {
            client.set_pinging(false);
            client.expect_save("native stop save", SOCKET_TIMEOUT);
            client.expect_closed("host stopped");
            if disabled {
                assert!(!client.native_events.iter().any(|e| matches!(e, NativeEvent::TerrorZone(_))),
                    "{id}: unexpected zone update for {}", client.label);
            }
        }
        let ended = self.expect("host-ended");
        assert_eq!(ended["id"], id);
        assert_eq!(ended["reason"], "stopped");
    }
}

#[test]
#[ignore = "requires a full D2R extraction or installation in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_control_named_creator_terror_zones() {
    for path in native_paths() {
        let (profile, native) = native_tables(&path);
        let tables = native.save_tables();
        let calendar = Calendar::load(&mut DataSource::open_native_d2r(&path).unwrap()).unwrap();
        let mut guest_save = character(tables, "Guest", CLASS);
        guest_save.head.quests.records[0].words[usize::from(real::EVE)] = 1 << qs::COMPLETED;
        guest_save.head.quests.records[1].words[usize::from(real::EVE)] = 1 << qs::COMPLETED;
        // Distinct levels expose a rotation scaled to the first guest instead of the creator.
        let mut founder_save = character(tables, NAME, CLASS);
        founder_save.head.header.level = 30;
        for (id, value) in [(12, 30), (13, 5_000_000)] {
            founder_save.stats.stats.iter_mut().find(|s| s.id == id).unwrap().value = Some(value);
        }
        founder_save.head.quests.records[0].words[usize::from(real::EVE)] = 1 << qs::COMPLETED;
        let mut nightmare_only = founder_save.clone();
        nightmare_only.head.quests.records.swap(0, 1);
        let mut previous_only = nightmare_only.clone();
        previous_only.head.quests.records[1].words[usize::from(real::EVE)] = 1 << qs::FINISHED_PREVIOUS;

        let mut control = Control::start(&path);
        for (id, difficulty, requested, creator, rotation) in [
            ("on", 0, Some(true), &founder_save, calendar.as_ref()),
            ("off", 0, Some(false), &founder_save, None),
            ("default-after-off", 0, None, &founder_save, calendar.as_ref()),
            ("nightmare-only", 0, Some(true), &nightmare_only, None),
            ("normal-only", 1, Some(true), &founder_save, None),
            ("previous-only", 1, Some(true), &previous_only, calendar.as_ref()),
        ] {
            let mode = if difficulty == 0 { "normal" } else { "nightmare" };
            let mut game = json!({"name": "Zone", "difficulty": mode, "creator": NAME});
            if let Some(enabled) = requested {
                game["terror_zones"] = json!(enabled);
            }
            let address = control.listen(id, game);

            let enter = |name: &'static str, save: &D2rSave| {
                let mut save = save.clone();
                if difficulty == 1 {
                    // Both Nightmare cases have the same title regardless of quest completion.
                    save.head.header.progression = 5;
                    save.head.header.town.swap(0, 1);
                }
                let mut client = Client::connect_with_profile(name, address, Some(profile));
                client.join_with_upload(name, CLASS, &save.encode_native(tables).unwrap());
                if difficulty == 0 {
                    client.expect_ready(EXPANSION_CLIENT_UPDATE);
                } else {
                    client.expect("Nightmare game", SOCKET_TIMEOUT, |m| {
                        matches!(m, ServerMessage::GameFlags(f) if f.difficulty == 1 && f.expansion == 1)
                    });
                    client.expect("ready", SOCKET_TIMEOUT, |m| matches!(m, ServerMessage::LoadSuccessful(_)));
                    client.set_pinging(true);
                }
                let start = now();
                client.join_act();
                (client, start)
            };
            // Finish the eligible guest's admission before the named creator even connects.
            let (mut guest, start) = enter("Guest", &guest_save);
            check_zone_at_difficulty(&zone(&mut guest), None, start, guest_save.level(), difficulty);
            let (mut founder, start) = enter(NAME, creator);
            let selected = zone(&mut founder);
            check_zone_at_difficulty(&selected, rotation, start, creator.level(), difficulty);
            if rotation.is_some() {
                assert_eq!(zone(&mut guest), selected, "guest receives the founder's selection");
            }

            control.stop(id, &mut [&mut guest, &mut founder], rotation.is_none());
        }

        // The first accepted login owns the choice even if it ends before any save arrives.
        let id = "interrupted";
        let address = control.listen(id, json!({"name": "Zone", "terror_zones": true}));
        let mut interrupted = Client::connect_with_profile(NAME, address, Some(profile));
        interrupted.join(NAME, CLASS);
        interrupted.expect_ready(EXPANSION_CLIENT_UPDATE);
        interrupted.set_pinging(false);
        interrupted.writer.lock().unwrap().shutdown(Shutdown::Write).unwrap();
        interrupted.expect_closed("creator disconnected before upload");
        let mut guest = Client::connect_with_profile("Guest", address, Some(profile));
        guest.join_with_upload("Guest", CLASS, &guest_save.encode_native(tables).unwrap());
        guest.expect_ready(EXPANSION_CLIENT_UPDATE);
        let start = now();
        guest.join_act();
        check_zone(&zone(&mut guest), None, start, guest_save.level());
        control.stop(id, &mut [&mut guest], true);

        control.send(json!({"cmd": "shutdown"}));
        control.expect("bye");
        control.host.finished();
    }
}

fn scout_id(client: &mut Client, owner: u32) -> u32 {
    let message = client.expect("Rogue Scout belonging to the entrant", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::AssignMerc(p) if p.owner_id == owner && p.pet_type == PET_TYPE_HIREABLE)
    });
    let ServerMessage::AssignMerc(pet) = message else { unreachable!() };
    assert_eq!(pet.monstats, ROGUE_SCOUT_CLASS);
    pet.pet_id
}

fn assigned(client: &mut Client, id: u32) {
    client.expect("living Rogue Scout in the room", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::AssignNpc(n) if n.unit_id == id && n.class_id == ROGUE_SCOUT_CLASS && n.life > 0)
    });
}

fn status_for(event: &NativeEvent, id: u32) -> bool {
    matches!(event, NativeEvent::MonsterStatus { unit_id, .. } if *unit_id == id)
}

fn allocate_strength(client: &mut Client, expected: u8) {
    client.send(ClientMessage::StatPoint(c2s::StatPoint { stat: 0 }));
    client.expect("strength allocation", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::StatByte(s) if (s.stat, s.value) == (0, expected))
    });
}

#[test]
#[ignore = "requires a full D2R extraction or installation in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_zone_update_and_visible_monster_status() {
    for path in native_paths() {
        let (host, address) = Host::start(&path, &[]);
        let (profile, native) = native_tables(&path);
        let tables = native.save_tables();
        let calendar = Calendar::load(&mut DataSource::open_native_d2r(&path).unwrap()).unwrap();
        let mut founder = character(tables, NAME, CLASS);
        founder.head.header.town[0] = 0x81;
        for quest in [real::ABLE_ACT2, real::EVE] {
            founder.head.quests.records[0].words[usize::from(quest)] = 1 << qs::COMPLETED;
        }
        let guest = character(tables, "Guest", CLASS).encode_native(tables).unwrap();
        let mut scout = character(tables, "Scout", CLASS);
        // A living, unequipped level-one Rogue with no immunity bonuses.
        scout.head.header.merc.seed = 0x1234;
        scout.head.header.merc.hireling_id = 1;
        scout.items.tail.as_mut().unwrap().mercenary.items = Some(Default::default());

        // The guest requests the resident first act before the creator requests Act II.
        // Pipeline both JoinActs so a cold world build cannot exhaust the logon deadline.
        let mut creator = Client::connect_with_profile(NAME, address, Some(profile));
        creator.send(ClientMessage::NewGame(native_game("Zone", NAME, CLASS, true)));
        creator.upload(&founder.encode_native(tables).unwrap());
        creator.expect_ready(EXPANSION_CLIENT_UPDATE);
        let mut near = Client::connect_with_profile("Guest", address, Some(profile));
        near.join_with_upload("Guest", CLASS, &guest);
        near.send(ClientMessage::JoinAct(c2s::JoinAct {}));
        near.expect_ready(EXPANSION_CLIENT_UPDATE);
        let start = now();
        creator.join_act();
        near.expect("guest load complete", LOAD_TIMEOUT, |m| matches!(m, ServerMessage::LoadComplete(_)));
        creator.expect("Lut Gholein", SOCKET_TIMEOUT, |m| {
            matches!(m, ServerMessage::LoadAct(a) if a.act == 1 && a.town_area == 40)
        });
        near.expect("Rogue Encampment", SOCKET_TIMEOUT, |m| {
            matches!(m, ServerMessage::LoadAct(a) if a.act == 0 && a.town_area == 1)
        });
        assert_eq!(zone(&mut near), TerrorZone { enabled: false, zone_id: 0, expires_at: 0, levels: vec![] });
        let selected = zone(&mut creator);
        check_zone(&selected, calendar.as_ref(), start, founder.level());
        if calendar.is_some() {
            assert_eq!(zone(&mut near), selected, "the admitted guest receives the creator's selection");
        }

        let mut owner = Client::connect_with_profile("Scout", address, Some(profile));
        owner.join_with_upload("Scout", CLASS, &scout.encode_native(tables).unwrap());
        owner.expect_ready(EXPANSION_CLIENT_UPDATE);
        let joined = now();
        owner.join_act();
        let replay = zone(&mut owner);
        if selected.enabled && now() < selected.expires_at as i64 {
            assert_eq!(replay, selected, "the current slot is replayed to a late joiner");
        } else {
            check_zone(&replay, calendar.as_ref(), joined, founder.level());
        }
        let player = owner.expect_player("Scout");
        let id = scout_id(&mut owner, player);
        assigned(&mut near, id);
        // The observer has only polled through the assignment, so a queued status is premature.
        assert!(!near.native_events.iter().any(|e| status_for(e, id)));
        assigned(&mut owner, id);
        for client in [&mut near, &mut owner] {
            let event = client.expect_native("assigned scout's status", SOCKET_TIMEOUT, |e| status_for(e, id));
            assert_eq!(event, NativeEvent::MonsterStatus { unit_id: id, level: 1, immunities: 0 });
        }
        assert_eq!(creator.expect_player("Scout"), player);
        allocate_strength(&mut near, 21);
        owner.leave();
        owner.expect_save("scout owner's leave save", SOCKET_TIMEOUT);
        owner.expect_closed("scout owner's departure");
        near.expect("departing scout removed", SOCKET_TIMEOUT, |m| {
            matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 1 && u.unit_id == id)
        });
        allocate_strength(&mut near, 22);
        near.leave();
        near.expect_closed("observer's departure");
        creator.expect_departure(player, "Scout", Some(3));
        creator.leave();
        let rest = creator.expect_closed("creator's departure");
        assert!(!rest.iter().any(|m| matches!(m, ServerMessage::AssignNpc(n) if n.unit_id == id)));
        for client in [&owner, &near, &creator] {
            assert!(!client.native_events.iter().any(|e| status_for(e, id)),
                "{}: repeated or out-of-view status for {id}", client.label);
        }
        host.finished();
    }
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA or D2R data for the classic table converter"]
fn classic_and_converted_games_assign_monsters_without_native_events() {
    let legacy = env::var_os("D2_SERVER_TEST_DATA").map(DataRoot::legacy);
    let converted = native_paths().into_iter().map(|path| DataRoot::new(DataKind::D2r, path));
    for root in legacy.into_iter().chain(converted) {
        let server = Server::start_with_data(None, 1, None, 1, root);
        let mut client = Client::connect(NAME, server.address);
        client.create("Classic", NAME, CLASS);
        client.upload(&with_hireling(character_save_with_gold(NAME, CLASS, 100)));
        client.expect_ready(EXPANSION_CLIENT_UPDATE);
        client.join_act();
        let owner = client.expect_player(NAME);
        let id = scout_id(&mut client, owner);
        assigned(&mut client, id);
        client.send(ClientMessage::DropGold(c2s::DropGold { unit_id: owner, gold: 100 }));
        client.expect("gold dropped after assignment", SOCKET_TIMEOUT, |m| matches!(m, ServerMessage::ItemWorld(_)));
        client.leave();
        // An extension on the classic stream also fails the ordinary frame reader before the save.
        let save = client.expect_save("classic leave save", SOCKET_TIMEOUT);
        assert_eq!(saved_name(&save), NAME.as_bytes());
        client.expect_closed("classic departure");
        assert!(client.native_events.is_empty());
        server.finished();
    }
}
