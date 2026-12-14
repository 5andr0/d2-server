//! Upload an older character, then rejoin with the save returned on leave.

use super::*;
use d2_save::save_sections::CountedCharacterSections;

const NAME: &str = "Oldtimer";
const CLASS: u8 = 1;
const POTION: [u8; 4] = *b"hp1 ";

fn refused(address: SocketAddr, label: &'static str, save: &[u8], expected: u32) {
    let mut guest = Client::connect(label, address);
    guest.join(NAME, CLASS);
    guest.expect_ready(EXPANSION_CLIENT_UPDATE);
    guest.set_pinging(false);
    guest.upload(save);
    guest.send(ClientMessage::JoinAct(c2s::JoinAct {}));
    guest.expect_refusal(expected);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn old_save_uploads_refuse_invalid_data_and_rejoin_with_the_converted_save() {
    let (tables, stat_cost) = item_tables_and_stat_cost();
    let width = |id: u32| {
        let row = stat_cost.rows.iter().find(|row| stat_cost.int(row, "ID") == i64::from(id))?;
        Some((
            u32::try_from(stat_cost.int(row, "CSvBits")).unwrap(),
            u32::try_from(stat_cost.int(row, "CSvParam")).unwrap(),
        ))
    };
    // A compact, non-quest item without realm data has the same layout in all four versions.
    let items = player_list(&[saved_item(&POTION, MODE_STORED, 0, 0, 0, None)], &tables);
    let server = Server::start(None, 2);
    let mut creator = Client::connect("creator", server.address);
    creator.create("OldGame", "Alpha", 0);
    creator.expect_ready(EXPANSION_CLIENT_UPDATE);
    creator.upload(&character_save("Alpha", 0));
    creator.join_act();

    for version in 0x5c..=0x5f {
        let gold = 1000 + version;
        let mut save = old_save(NAME, CLASS, version, gold, &items, width);

        // Counting the first byte of the inventory as another rank hides its marker
        // from the converter. A bad header must still win over that section error.
        let mut bad = save.clone();
        bad[SAVED_SKILL_COUNT_OFFSET] = 2;
        if version == 0x5c {
            refused(server.address, "checksum", &bad, code::BAD_FILE);
            for (label, offset, value, error) in [
                ("name", SAVED_NAME_OFFSET, b'X', code::BAD_CHARACTER),
                ("mode", SAVED_STATUS_OFFSET, 0, code::CLASSIC_IN_EXPANSION),
            ] {
                let mut wrong_header = bad.clone();
                wrong_header[offset] = value;
                seal(&mut wrong_header);
                refused(server.address, label, &wrong_header, error);
            }
        }
        seal(&mut bad);
        refused(server.address, "inventory", &bad, code::BAD_INVENTORY);

        // Every refusal must release the only guest seat and the character name.
        for pass in ["legacy upload", "rejoin"] {
            let mut guest = Client::connect(pass, server.address);
            guest.join_with_upload(NAME, CLASS, &save);
            guest.expect_ready(EXPANSION_CLIENT_UPDATE);
            guest.join_act();
            let id = guest.expect_player(NAME);
            assert_eq!(creator.expect_player(NAME), id, "{version:#x} {pass}");
            guest.expect("the stored potion", SOCKET_TIMEOUT, |message| {
                matches!(item_message(message), Some((_, _, Some(POTION), Some(ItemMode::Stored))))
            });
            guest.leave();
            save = guest.expect_save("the leave save", SOCKET_TIMEOUT);
            guest.expect_closed("the guest's departure");
            creator.expect_departure(id, NAME, Some(3));

            let header = SaveHeader::parse(&save).expect("a version-96 save with valid length and checksum");
            assert_eq!(header.name, NAME.as_bytes());
            assert_eq!(header.class_id, CLASS);
            let sections = CountedCharacterSections::parse(&save, width).unwrap();
            let carried = sections.stats.iter().find(|stat| stat.id == STAT_GOLD).unwrap();
            assert_eq!(carried.value, gold, "{version:#x} {pass}");
            let mut ranks = [0; SKILL_COUNT];
            ranks[0] = 1;
            assert_eq!(sections.skill_ranks, ranks, "{version:#x} {pass}");
            let mut at = sections.items_offset;
            let inventory = read_item_list(&save, &mut at, &tables).unwrap();
            assert_eq!(codes(&inventory), [POTION], "{version:#x} {pass}");
        }
    }
    creator.leave();
    creator.expect_closed("the creator's departure");
    server.finished();
}
