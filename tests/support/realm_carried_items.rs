//! Realm item restoration across a process restart.
//!
//! After 0x0B and 0x5F, the load sends items in save order, then hotkeys and both
//! skills. Clearing the update list prevents a second send. Stored and belt items
//! use 0x9C actions 4 and 0x0E. Equipped items use 0x9D action 6 with the player
//! as owner. Arm slots follow other roots, placing the equipped weapon last.

use d2_items::item_codec::{Extended, F_JUSTSAVED, MODE_BELT, MODE_EQUIP, NormalData, Quality};

use super::*;

const GAME_ID: u16 = 0x4123;
const LEVEL: u8 = 9;
const REVISION: &[u8] = b"51";
const CHARACTER: CharacterFixture = CharacterFixture {
    name: "CarriedHero",
    ..PRIMARY_CHARACTER
};
/// Right arm slot.
const RIGHT_ARM: u32 = 4;

struct Installed {
    tables: ItemSaveTables,
    components: Vec<([u8; 4], u8)>,
    /// weapons.txt `durability` of the short sword.
    sword_durability: i64,
}

fn installed(data: &Path) -> Installed {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let [stat_cost, item_types, weapons, armor, misc] =
        ["itemstatcost", "itemtypes", "weapons", "armor", "misc"].map(|name| {
            let path = format!(r"data\global\excel\{name}.txt");
            let bytes = archives.read(&path).unwrap().unwrap().bytes;
            Table::parse(name, &bytes)
        });
    let tables =
        ItemSaveTables::from_tables(&stat_cost, &item_types, &weapons, &armor, &misc).unwrap();
    let mut components = Vec::new();
    for (table, code) in [(&misc, "hp1"), (&weapons, "ssd")] {
        let row = table
            .rows
            .iter()
            .find(|row| table.get(row, "code") == code)
            .unwrap_or_else(|| panic!("installed {code}"));
        let mut padded = *b"    ";
        padded[..code.len()].copy_from_slice(code.as_bytes());
        components.push((padded, table.get(row, "component").parse().unwrap()));
    }
    let sword_durability = weapons
        .rows
        .iter()
        .find(|row| weapons.get(row, "code") == "ssd")
        .map(|row| weapons.get(row, "durability").parse().unwrap())
        .unwrap();
    Installed {
        tables,
        components,
        sword_durability,
    }
}

fn sword(durability: i64) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode: MODE_EQUIP,
        ground: None,
        body_loc: RIGHT_ARM,
        // Equipped items occupy cell (body_loc, 0) on the equipment grid.
        x: RIGHT_ARM,
        y: 0,
        page: 0,
        ear: None,
        code: *b"ssd ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed: 0x2468_ace1,
            ilvl: 3,
            quality: Quality::Normal(NormalData::default()),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: Some(durability),
            cur_dur: Some(durability),
            gold: None,
            quantity: None,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

fn potion(mode: u32, x: u32, page: u32) -> Item {
    Item {
        flags: F_COMPACT | F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode,
        ground: None,
        body_loc: 0,
        x,
        y: 0,
        page,
        ear: None,
        code: *b"hp1 ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: None,
        socketed: Vec::new(),
    }
}

/// Save the stored potion, belt potion and equipped weapon in that order.
fn carried_save(installed: &Installed) -> Vec<u8> {
    let mut save = CHARACTER.realm_save(LEVEL);
    // No saved hotkey: the load sends no 0x7B after the items.
    for slot in 0..HOTKEY_SLOTS {
        set_fixture_hotkey(&mut save, slot, [0xff, 0xff, 0, 0]);
    }
    // The fixture's empty player and corpse lists.
    let inventory_at = save
        .windows(8)
        .rposition(|window| window == b"JM\0\0JM\0\0")
        .expect("empty player and corpse lists");
    let mut list = b"JM\x03\x00".to_vec();
    for item in [
        potion(MODE_STORED, 0, 1),
        potion(MODE_BELT, 0, 0),
        sword(installed.sword_durability),
    ] {
        write_item(&mut list, &item, &installed.tables).unwrap();
    }
    save.splice(inventory_at..inventory_at + 4, list);
    finalize_character_save(&mut save);
    // The live level defaults to zero because this fixture has no level stat.
    // A leave then changes only the timestamp, so the store skips the write.
    save[0x34..0x38].fill(0xff);
    let level = fixture_level(&save);
    make_save_file_rules::apply_make_save_file_rules(
        &mut save,
        make_save_file_rules::LiveHeader::normal(level),
    );
    finalize_character_save(&mut save);
    save
}

/// (opcode, action, component, item GUID, owner) of each join item message, and its bits.
type JoinItem = ((u8, u8, u8, u32, Option<(u8, u32)>), Vec<u8>);

fn join_item(message: ServerMessage) -> JoinItem {
    match message {
        ServerMessage::ItemWorld(item) => (
            (0x9c, item.action, item.component, item.item_id, None),
            item.bits,
        ),
        ServerMessage::ItemOwned(item) => (
            (
                0x9d,
                item.action,
                item.component,
                item.item_id,
                Some((item.owner_type, item.owner_id)),
            ),
            item.bits,
        ),
        other => panic!("expected a join item message, got {other:?}"),
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data in D2_SERVER_TEST_DATA"]
fn realm_executable_sends_saved_item_records_at_join_across_a_restart() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let installed = installed(Path::new(&data));
    let component = |code: &[u8; 4]| {
        installed
            .components
            .iter()
            .find(|(item, _)| item == code)
            .unwrap()
            .1
    };
    let mut redis = FixtureStore::start();
    let store = redis.address();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32
        ^ std::process::id();
    let first_gsid = (nonce & 0x7fff_ffff) + 1;
    let first_sequence = (nonce.rotate_left(11) & 0xffff_ff00).max(256);
    let account = format!("Car{nonce:08x}");
    let save_key = format!("realmd:char:{account}:{}", CHARACTER.name);
    let version_key = format!("realmd:charver:{account}/{}", CHARACTER.name);
    let saved = carried_save(&installed);
    // The player list (three roots) through the end of the save.
    let lists = |bytes: &[u8]| -> Vec<u8> {
        let at = bytes
            .windows(4)
            .position(|window| window == b"JM\x03\x00")
            .expect("the saved player list");
        bytes[at..].to_vec()
    };
    redis.seed(&save_key, &saved);
    redis.seed(&version_key, REVISION);
    let member = RealmMember {
        character: CHARACTER,
        account: &account,
        level: saved[0x2b],
    };
    let changes = [(1, 1, member), (2, 0, member)];
    let portal_flags = installed_owner_portal_flags();

    let mut sessions: Vec<Vec<JoinItem>> = Vec::new();
    for phase in 0..2_u32 {
        let gsid = first_gsid + phase;
        let sequence = first_sequence + 2 * phase;
        let game_id = GAME_ID + phase as u16;
        let server_key = format!("realmd:gs:{gsid:x}");
        let queue = format!("realmd:gsq:{gsid:x}");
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
            .args(["--game-count", "1", "--write-saves"]);
        let (server, address) = Host::spawn(command);
        assert_eq!(
            redis.get(&server_key).unwrap(),
            realm_heartbeat(address, 0, false)
        );
        let mut create = vec![0, 1, 0, 0]; // Normal expansion.
        create.extend_from_slice(format!("Car{phase}{nonce:08x}").as_bytes());
        create.extend_from_slice(b"\0\0\0");
        let reply = redis.request(&queue, 0x20, sequence, &create);
        assert_realm_reply(&reply, 0x20, sequence, 0, game_id);
        let mut join = u32::from(game_id).to_le_bytes().repeat(2);
        join.extend_from_slice(CHARACTER.name.as_bytes());
        join.push(0);
        join.extend_from_slice(account.as_bytes());
        join.extend_from_slice(b"\0\0");
        let reply = redis.request(&queue, 0x21, sequence + 1, &join);
        assert_realm_reply(&reply, 0x21, sequence + 1, 0, game_id);

        let mut peer = connect(address, false);
        send_realm_logon(&mut peer, 0, game_id, CHARACTER.class_id, CHARACTER.name);
        expect_realm_ready(&mut peer);
        expect_character_pong(&mut peer);
        assert_realm_membership(&mut redis, game_id, &changes[..1], false);

        peer.write_all(&[0x6b]).unwrap();
        assert_character_owner_bootstrap(&mut peer, CHARACTER, 1, portal_flags);
        let items: Vec<JoinItem> = (0..3).map(|_| join_item(receive(&mut peer))).collect();
        // Nothing else is queued: the load cleared the update list.
        expect_character_pong(&mut peer);
        let heads: Vec<_> = items.iter().map(|(head, _)| *head).collect();
        let guids: Vec<u32> = heads.iter().map(|head| head.3).collect();
        // The load appends updates in save order.
        assert_eq!(
            heads,
            [
                (0x9c, 4, component(b"hp1 "), guids[0], None),
                (0x9c, 0x0e, component(b"hp1 "), guids[1], None),
                (0x9d, 6, component(b"ssd "), guids[2], Some((0, 1))),
            ],
            "phase {phase}"
        );
        assert!(guids.iter().all(|&guid| guid != 0));
        assert!(guids[0] != guids[1] && guids[1] != guids[2] && guids[0] != guids[2]);
        sessions.push(items);

        peer.write_all(&[0x69]).unwrap();
        let mut leave = [0; 3];
        peer.read_exact(&mut leave).unwrap();
        assert_eq!(leave, [0xb0, 0x05, 0x06]);
        assert_eq!(peer.read(&mut [0]).unwrap(), 0, "data after graceful leave");
        server.finish();
        assert_realm_closed(&mut redis, &server_key, address, game_id, &changes);
        // Saving rewrites the header but preserves the player and corpse lists
        // and the expansion tail byte for byte.
        let written = redis.get(&save_key).expect("committed save");
        assert_eq!(lists(&written), lists(&saved), "phase {phase}");
    }
    // The restarted process restores the same records: the same messages, and the same item
    // bits, under the GUIDs of its own game.
    let bits = |session: &[JoinItem]| -> Vec<Vec<u8>> {
        session.iter().map(|(_, bits)| bits.clone()).collect()
    };
    assert_eq!(bits(&sessions[0]), bits(&sessions[1]));
}
