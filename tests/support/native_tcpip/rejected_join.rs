// SPDX-License-Identifier: AGPL-3.0-or-later
//! A joiner whose save cannot enter the world leaves alone; the host and its players go on.

use super::*;
use d2_gs::d2r_mods::ClientModEntry;
use std::{fs, path::PathBuf};

const VISITOR: &str = "Visitor";
const LATER: &str = "Later";
const MOD: &str = "pages";
const MOD_VERSION: &str = "0.1.0";
const CHARM_PAGE: u8 = 6;

struct Mods(PathBuf);

impl Mods {
    fn new(test: &str) -> Self {
        let root = std::env::temp_dir().join(format!("d2-server-{test}-{}", std::process::id()));
        let package = root.join("pages");
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("mod.toml"),
            format!(
                "id = \"{MOD}\"\nname = \"Pages\"\nversion = \"{MOD_VERSION}\"\nbuiltin_plugin = \"player-pages\"\n\
                 [config.player-pages]\nenabled = true\n\
                 [[config.player-pages.pages]]\npage_id = {CHARM_PAGE}\ncols = 16\nrows = 16\n\
                 charm_rects = [[0, 0, 10, 6]]\n"
            ),
        )
        .unwrap();
        Self(root)
    }
}

impl Drop for Mods {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The potion of `character` moved into the charm area of the extra page.
fn potion_among_charms(tables: &dyn SaveTables, name: &str) -> Vec<u8> {
    let mut save = character(tables, name, CLASS);
    let stored = save.items.player.items[0].item.stored.as_mut().unwrap();
    (stored.page, stored.x, stored.y) = (CHARM_PAGE + 1, 0, 0);
    save.encode_native(tables).unwrap()
}

/// Two potions of `character` in one backpack cell.
fn two_potions_in_one_cell(tables: &dyn SaveTables, name: &str) -> Vec<u8> {
    let mut save = character(tables, name, CLASS);
    let twin = save.items.player.items[0].clone();
    save.items.player.items.push(twin);
    save.items.player.count = 2;
    save.encode_native(tables).unwrap()
}

fn connect(address: SocketAddr, profile: d2r::Profile, name: &'static str) -> Client {
    let installed = ClientModEntry { mod_id: MOD.into(), version: MOD_VERSION.into() };
    Client::connect_with_mods(name, address, Some(profile), &[installed])
}

fn enter(address: SocketAddr, profile: d2r::Profile, name: &'static str, save: &[u8]) -> Client {
    let mut client = connect(address, profile, name);
    client.join(name, CLASS);
    client.upload(save);
    client.expect_ready(EXPANSION_CLIENT_UPDATE);
    client.join_act();
    client.expect_player(name);
    client
}

fn turned_away(address: SocketAddr, profile: d2r::Profile, save: &[u8]) {
    let mut client = connect(address, profile, VISITOR);
    client.join(VISITOR, CLASS);
    client.upload(save);
    client.expect_ready(EXPANSION_CLIENT_UPDATE);
    client.send(ClientMessage::JoinAct(c2s::JoinAct {}));
    let messages = client.expect_closed("a rejected save");
    let saved = messages.iter().any(|message| matches!(message, ServerMessage::SavePart(_)));
    assert!(!saved, "the rejected player was sent a save");
}

fn strength(client: &mut Client, value: u8) {
    client.send(ClientMessage::StatPoint(c2s::StatPoint { stat: 0 }));
    client.expect("strength allocation", SOCKET_TIMEOUT, |message| {
        matches!(message, ServerMessage::StatByte(s) if (s.stat, s.value) == (0, value))
    });
}

fn rejected_beside_a_player(test: &str, rejected: fn(&dyn SaveTables, &str) -> Vec<u8>) {
    for path in native_paths() {
        let (profile, native) = native_tables(&path);
        let tables = native.save_tables();
        let mods = Mods::new(test);
        let (host, address) = Host::start(&path, &["--game-name", "Rejoin", "--mods-dir", mods.0.to_str().unwrap()]);
        let original = character(tables, NAME, CLASS);
        let mut owner = enter(address, profile, NAME, &original.encode_native(tables).unwrap());

        turned_away(address, profile, &rejected(tables, VISITOR));
        strength(&mut owner, 21);

        let healthy = character(tables, LATER, CLASS).encode_native(tables).unwrap();
        let mut later = enter(address, profile, LATER, &healthy);
        let later_id = owner.expect_player(LATER);
        later.leave();
        later.expect_save("the later player's save", SOCKET_TIMEOUT);
        later.expect_closed("the later player's departure");
        owner.expect_departure(later_id, LATER, None);
        // The departure checkpoint of every survivor.
        owner.expect_save("the owner's checkpoint", SOCKET_TIMEOUT);

        strength(&mut owner, 22);
        owner.leave();
        let bytes = owner.expect_save("the owner's save", SOCKET_TIMEOUT);
        owner.expect_closed("the owner's departure");
        host.finished();
        let save = D2rSave::parse_native(&bytes, tables).unwrap();
        let strength = save.stats.stats.iter().find(|stat| stat.id == 0).unwrap().value;
        assert_eq!((save.name().as_str(), strength, save.items.player.count), (NAME, Some(22), 1));
    }
}

#[test]
#[ignore = "requires a full D2R extraction or installation in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn an_item_among_the_charms_turns_away_only_its_player() {
    rejected_beside_a_player("charm-page", potion_among_charms);
}

#[test]
#[ignore = "requires a full D2R extraction or installation in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn overlapping_items_turn_away_only_their_player() {
    rejected_beside_a_player("overlap", two_potions_in_one_cell);
}

#[test]
#[ignore = "requires a full D2R extraction or installation in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn a_rejected_first_player_ends_the_host_cleanly() {
    for path in native_paths() {
        let (profile, native) = native_tables(&path);
        let (host, address) = Host::start(&path, HOSTED);
        turned_away(address, profile, &two_potions_in_one_cell(native.save_tables(), VISITOR));
        host.finished();
    }
}
