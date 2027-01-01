//! Two fresh CLI hosts share only the character bytes returned over loopback.

#[path = "native_tcpip/colossal_summit.rs"]
mod colossal_summit;
#[path = "native_tcpip/rejected_join.rs"]
mod rejected_join;
#[path = "native_tcpip/shared_stash.rs"]
mod shared_stash;
#[path = "native_tcpip/zone_and_status.rs"]
mod zone_and_status;

#[path = "native_fixture.rs"]
mod fixture;

use super::*;
use fixture::{native_paths, native_tables};
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
};

use d2_items::{
    d2r_item_codec::{D2rItemData, d2r_from_item},
    items::{InvPage, ItemAction},
};
use d2_save::{
    d2r::{D2rSave, game_version},
    layout::{
        d2r_head::HeaderLadder,
        d2r_item_lists::Record,
    },
};
use d2_server::data_source::DataSource;
use d2_tables::SaveTables;

const NAME: &str = "Native";
const CLASS: u8 = 0;
const POTION: [u8; 4] = *b"hp1 ";
const HOSTED: &[&str] = &["--game-name", "Rejoin"];

fn native_game(game: &str, name: &str, class_id: u8, terror_zones: bool) -> c2s::NewGame {
    c2s::NewGame {
        game_name: game.as_bytes().to_vec(),
        game_type: 2,
        class_id,
        client_name: name.as_bytes().to_vec(),
        game_flags: EXPANSION_CLIENT_UPDATE,
        ..Default::default()
    }.with_d2r_terror_zones(terror_zones)
}

/// A level-two character with one rank in the first class skill and a backpack potion.
fn character(tables: &dyn SaveTables, name: &str, class: u8) -> D2rSave {
    let mut save = fixture::initialized_character(name, class);
    // The four synthetic realm words have no counterpart in the classic item.
    let potion = saved_item(&POTION, MODE_STORED, 0, 1, 1, None);
    let data = D2rItemData { realm: Some(vec![11, 22, 33, 44]), ..Default::default() };
    let item = d2r_from_item(&potion, &data, 0, d2r::SAVE_VERSION, tables).unwrap();
    save.items.player.count = 1;
    save.items.player.items.push(Record { item, socketed: Vec::new() });
    save
}

struct Host(Child);

impl Host {
    fn start(path: &Path, game_args: &[&str]) -> (Self, SocketAddr) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["serve-tcpip", "-ip", "127.0.0.1:0", "--d2r", "--data", "d2r", "--data-dir"])
            .arg(path)
            .args(["--game-seed", "1"])
            .args(game_args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        let mut host = Self(command.spawn().expect("start native serve-tcpip"));
        let stdout = host.0.stdout.take().unwrap();
        let (ready, listening) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(bound) = line.strip_prefix("listening on ") {
                    let _ = ready.send(bound.parse::<SocketAddr>().unwrap());
                }
            }
        });
        let address = listening.recv_timeout(LOAD_TIMEOUT).expect("native host announces its listener");
        assert!(address.ip().is_loopback());
        (host, address)
    }

    fn finished(mut self) {
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                assert!(status.success(), "native serve-tcpip exited with {status}");
                return;
            }
            assert!(Instant::now() < deadline, "native host still running after the last player left");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn reject_mismatches(address: SocketAddr, profile: d2r::Profile, original: &D2rSave, tables: &dyn SaveTables) {
    fixture::reject_profiles(profile, || Client::socket(address));

    // Both editions are expansion games. A valid v105 save from edition two must
    // fail the edition check and release the name for the real rejoin.
    let mut wrong = original.clone();
    let HeaderLadder::LadderV104(ladder) = &mut wrong.head.header.ladder else { unreachable!() };
    ladder.game_version = game_version::EXPANSION;
    wrong.items.tail.as_mut().unwrap().demon = None;
    let mut client = Client::connect_with_profile("wrong edition", address, Some(profile));
    client.join(NAME, CLASS);
    client.expect_ready(EXPANSION_CLIENT_UPDATE);
    client.set_pinging(false);
    client.upload(&wrong.encode_native(tables).unwrap());
    client.send(ClientMessage::JoinAct(c2s::JoinAct {}));
    client.expect_refusal(code::VERSION_MISMATCH);
}

fn backpack(client: &mut Client, x: u8) -> u32 {
    let message = client.expect("potion in backpack", SOCKET_TIMEOUT, |message| {
        matches!(message, ServerMessage::ItemWorld(item) if item.action == ItemAction::PutInContainer.raw())
    });
    let (id, _, code, mode) = item_message(&message).unwrap();
    assert_eq!((code, mode), (Some(POTION), Some(ItemMode::Stored)));
    let ServerMessage::ItemWorld(item) = message else { unreachable!() };
    assert!(matches!(decode_item_bits(&item.bits).location,
        Some(ItemLocation::Stored { x: cell, y: 1, page: Some(InvPage::Inventory), .. }) if cell == x));
    id
}

fn check_save(save: &D2rSave, original: &D2rSave, spent: u8) {
    assert_eq!((save.version(), save.game_version()), (105, game_version::WARLOCK));
    assert_eq!(save.name(), NAME);
    assert_eq!((save.class(), save.level()), (CLASS, 2));
    let stat = |id| save.stats.stats.iter().find(|r| r.id == id && r.param == Some(0)).unwrap().value.unwrap();
    assert_eq!((stat(0), stat(4)), (20 + u64::from(spent), 5 - u64::from(spent)));
    assert_eq!(stat(14), 123);
    assert_eq!(save.skills.ranks, original.skills.ranks);
    assert_eq!(save.head.header.ladder, original.head.header.ladder);
    assert_eq!(save.head.header.reserved, original.head.header.reserved);
    assert_eq!(save.items.tail, original.items.tail);
    assert_eq!(save.items.trailing, original.items.trailing);
    assert_eq!(save.items.player.count, 1);
    let item = &save.items.player.items[0].item;
    assert_eq!(item.compact, original.items.player.items[0].item.compact);
    let pos = item.stored.as_ref().unwrap();
    assert_eq!((pos.page, pos.x, pos.y), (1, 1 + spent, 1));
}

#[test]
#[ignore = "requires a full D2R extraction or installation in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_cold_upload_edit_leave_and_rejoin() {
    for path in native_paths() {
        let (profile, native) = native_tables(&path);
        let tables = native.save_tables();
        let original = character(tables, NAME, CLASS);
        let mut bytes = original.encode_native(tables).unwrap();

        for spent in 1..=2 {
            let rejoin = spent == 2;
            let (host, address) = Host::start(&path, if rejoin { HOSTED } else { &[] });
            if rejoin {
                reject_mismatches(address, profile, &original, tables);
            }
            let mut client = Client::connect_with_profile(NAME, address, Some(profile));
            if rejoin {
                client.join(NAME, CLASS);
            } else {
                client.send(ClientMessage::NewGame(native_game("NativeGame", NAME, CLASS, true)));
            }
            // Pipeline the upload immediately, even while the first world is loading.
            client.upload(&bytes);
            client.expect_ready(EXPANSION_CLIENT_UPDATE);
            client.join_act();
            let owner = client.expect_player(NAME);
            client.expect("placement in the Rogue Encampment", SOCKET_TIMEOUT, |message| {
                matches!(message, ServerMessage::LoadAct(act) if act.act == 0 && act.town_area == 1)
            });
            let item_id = backpack(&mut client, spent);
            client.send(ClientMessage::StatPoint(c2s::StatPoint { stat: 0 }));
            for (stat, value) in [(0, 20 + spent), (4, 5 - spent)] {
                client.expect("strength allocation", SOCKET_TIMEOUT, |message| {
                    matches!(message, ServerMessage::StatByte(s) if (s.stat, s.value) == (stat, value))
                });
            }
            client.send(ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id }));
            client.expect("potion on cursor", SOCKET_TIMEOUT, |message| {
                matches!(message, ServerMessage::ItemOwned(i)
                    if i.owner_id == owner && i.item_id == item_id && i.action == ItemAction::RemoveFromContainer.raw())
            });
            client.send(ClientMessage::ItemToBuffer(c2s::ItemToBuffer {
                item_id, x: u32::from(spent + 1), y: 1, page: 0,
            }));
            assert_eq!(backpack(&mut client, spent + 1), item_id);
            client.leave();
            bytes = client.expect_save("native leave save", SOCKET_TIMEOUT);
            client.expect_closed("the native player's departure");
            host.finished();
            let save = D2rSave::parse_native(&bytes, tables).unwrap();
            check_save(&save, &original, spent);
            assert_eq!(save.encode_native(tables).unwrap(), bytes);
        }
    }
}

const WARLOCK: u8 = 7;
const WARLOCK_NAME: &str = "AshenWarlock火";
const SUMMON_GOATMAN: u16 = 373;

fn reject_bad_checksum(address: SocketAddr, profile: d2r::Profile, tables: &dyn SaveTables) {
    // The shortest native name must reach save admission. Only the checksum is wrong.
    let mut bad = character(tables, "W", WARLOCK).encode_native(tables).unwrap();
    *bad.last_mut().unwrap() ^= 1;
    let mut guest = Client::connect_with_profile("bad checksum", address, Some(profile));
    guest.join("W", WARLOCK);
    guest.expect_ready(EXPANSION_CLIENT_UPDATE);
    guest.set_pinging(false);
    guest.upload(&bad);
    guest.send(ClientMessage::JoinAct(c2s::JoinAct {}));
    guest.expect_refusal(code::BAD_FILE);
}

#[test]
#[ignore = "requires a full D2R extraction or installation in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_warlock_large_save_skill_and_rejoin() {
    assert_eq!(WARLOCK_NAME.len(), 15);
    for path in native_paths() {
        let (profile, native) = native_tables(&path);
        let tables = native.save_tables();
        let mut original = character(tables, WARLOCK_NAME, WARLOCK);
        // Keep opaque data across many upload and return parts, including embedded NULs.
        original.items.trailing = (0..=u8::MAX).cycle().take(16 * 1024).collect();
        let mut bytes = original.encode_native(tables).unwrap();

        for rejoin in [false, true] {
            assert!(bytes.len() > 16 * 1024);
            let (host, address) = Host::start(&path, if rejoin { HOSTED } else { &[] });
            let mut client = Client::connect_with_profile(WARLOCK_NAME, address, Some(profile));
            if rejoin {
                client.join(WARLOCK_NAME, WARLOCK);
            } else {
                client.send(ClientMessage::NewGame(native_game("Warlock", WARLOCK_NAME, WARLOCK, true)));
            }
            client.upload(&bytes);
            client.expect_ready(EXPANSION_CLIENT_UPDATE);
            client.join_act();
            let owner = client.expect_player(WARLOCK_NAME);
            client.expect("Warlock assignment", SOCKET_TIMEOUT, |message| {
                matches!(message, ServerMessage::CreatePlayer(p) if p.unit_id == owner
                    && p.class_id == WARLOCK && trimmed(&p.name) == WARLOCK_NAME.as_bytes())
            });
            client.expect("learned Summon Goatman", SOCKET_TIMEOUT, |message| {
                matches!(message, ServerMessage::BaseSkillLevels(s) if s.unit_id == owner
                    && s.skills.iter().any(|row| (row.skill, row.level) == (SUMMON_GOATMAN, 1)))
            });
            let right = |skill| ServerMessage::SetSkill(s2c::SetSkill {
                unit_type: 0, unit_id: owner, hand: 0, skill, owner_id: u32::MAX,
            });
            if !rejoin {
                client.expect("initial right attack", SOCKET_TIMEOUT, |m| *m == right(0));
                reject_bad_checksum(address, profile, tables);
                client.send(ClientMessage::SelectSkill(c2s::SelectSkill {
                    skill: SUMMON_GOATMAN, hand: 0, source: u32::MAX,
                }));
            }
            client.expect("Summon Goatman on the right", SOCKET_TIMEOUT, |m| *m == right(SUMMON_GOATMAN));
            client.leave();
            bytes = client.expect_save("Warlock leave save", SOCKET_TIMEOUT);
            client.expect_closed("the Warlock's departure");
            host.finished();

            let save = D2rSave::parse_native(&bytes, tables).unwrap();
            assert_eq!((save.version(), save.game_version()), (d2r::SAVE_VERSION, game_version::WARLOCK));
            assert_eq!((save.class(), save.level()), (WARLOCK, 2));
            assert_eq!(save.name(), WARLOCK_NAME);
            assert_eq!(save.skills.ranks, original.skills.ranks);
            let selected = &save.head.header.selected_skills[1];
            assert_eq!((selected.skill, selected.item_index), (SUMMON_GOATMAN, 0));
            assert_eq!(save.items.tail, original.items.tail);
            assert_eq!(save.items.trailing, original.items.trailing);
            assert_eq!(save.encode_native(tables).unwrap(), bytes);
        }
    }
}

#[path = "native_tcpip/warlock_events.rs"]
mod warlock_events;

/// A real native peer discovers the channel, runs the installed guest and receives
/// the result on its own connection.
#[test]
#[ignore = "requires D2_SERVER_TEST_DATA_D2R and D2_SERVER_TEST_DEVTOOLS"]
fn devtools_commands_over_tcp() {
    use serde_json::{Value, json};
    let package = PathBuf::from(env::var_os("D2_SERVER_TEST_DEVTOOLS").unwrap());
    let mods = tempfile::tempdir().unwrap();
    let dir = mods.path().join("devtools");
    std::fs::create_dir(&dir).unwrap();
    let text = std::fs::read_to_string(package.join("mod.toml"))
        .unwrap()
        .replace("enabled = false", "enabled = true");
    let manifest = d2_mod::ModManifest::parse_toml(&text).unwrap();
    assert!(manifest.enabled);
    std::fs::write(dir.join("mod.toml"), text).unwrap();
    std::fs::copy(package.join("server.wasm"), dir.join("server.wasm")).unwrap();
    let path = native_paths().into_iter().next().unwrap();
    let (profile, native) = native_tables(&path);
    let tables = native.save_tables();
    let (host, address) = Host::start(&path, &["--mods-dir", mods.path().to_str().unwrap()]);
    let mut socket = Client::socket(address);
    let mods = d2r::negotiate_client_with_mods(
        &mut socket,
        profile,
        &[d2r::ClientModEntry {
            mod_id: manifest.id.clone(),
            version: manifest.version,
        }],
    )
    .unwrap();
    let channel = mods
        .mods
        .iter()
        .find(|m| m.mod_id == manifest.id)
        .unwrap()
        .channel_id;
    let mut client = Client::after_negotiation(NAME, socket, true);
    client.send(ClientMessage::NewGame(native_game(
        "DevGame", NAME, CLASS, false,
    )));
    client.upload(
        &character(tables, NAME, CLASS)
            .encode_native(tables)
            .unwrap(),
    );
    client.expect_ready(EXPANSION_CLIENT_UPDATE);
    client.join_act();
    let owner = client.expect_player(NAME);
    let mut id = 0u32;
    let mut run =
        |op: Value| {
            id += 1;
            let mut bytes = id.to_le_bytes().to_vec();
            bytes.extend(op.to_string().as_bytes());
            let outbound = d2r::encode_mod_message(channel, &bytes).unwrap();
            client.writer.lock().unwrap().write_all(&outbound).unwrap();
            let event = client.expect_native("DevTools reply", SOCKET_TIMEOUT, |event| {
                matches!(event, d2r::Event::ModMessage { channel_id, .. } if *channel_id == channel)
            });
            let d2r::Event::ModMessage { payload, .. } = event else {
                unreachable!()
            };
            assert_eq!(payload[..4], id.to_le_bytes());
            let result: Value = serde_json::from_slice(&payload[4..]).unwrap();
            assert_eq!(result["ok"], true, "{op}: {result}");
            eprintln!("DevTools TCP {} passed", op["op"]);
            result
        };
    assert_eq!(
        run(json!({"op":"commands"}))["commands"]
            .as_array()
            .unwrap()
            .len(),
        14
    );
    assert_eq!(run(json!({"op":"player"}))["guid"], owner);
    assert_eq!(run(json!({"op":"god","on":true}))["on"], true);
    assert_eq!(run(json!({"op":"gold","amount":7}))["gold"], 130);
    assert_eq!(run(json!({"op":"heal"}))["healed"], true);
    assert_eq!(run(json!({"op":"players","count":3}))["effective"], 3);
    assert_eq!(run(json!({"op":"level","level":3}))["level"], 3);
    assert_eq!(run(json!({"op":"respec"}))["reset"], true);
    assert_eq!(run(json!({"op":"warp","level":2}))["level"], 2);
    assert_eq!(run(json!({"op":"spawn-item","code":"hp1"}))["code"], "hp1");
    assert_eq!(
        run(json!({"op":"spawn-corpse","class":5,"count":2}))["count"],
        2
    );
    let monster = run(json!({"op":"spawn-monster","class":5,"dx":4}));
    assert_eq!(
        run(json!({"op":"monster","guid":monster["guid"]}))["class"],
        5
    );
    assert!(run(json!({"op":"killall"}))["killed"].as_u64().unwrap() > 0);
    client.leave();
    let bytes = client.expect_save("DevTools exit", SOCKET_TIMEOUT);
    D2rSave::parse_native(&bytes, tables).unwrap();
    client.expect_closed("exit");
    host.finished();
}
