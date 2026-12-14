use d2_gs::unit_states::{StateMessage, StateStat, decode_state_message};
use d2_items::item_codec::ItemSaveData;
use d2_tables::{SaveTables, TxtSaveTables};

use super::*;
use crate::character::{bootstrap, read_excel, saved_stats::SavedStatSchema};
use crate::item::ground::LootData;
use crate::monster::states::{self, STATES_MEMBER, StatList, StateRules, UnitStates};

fn check_state_messages(fields: &Table, rules: &StateRules) {
    let mut unit = UnitStates::default();
    let mut expected = Vec::new();
    // Keep each list within the game's sixteen-entry limit. Follow the
    // mastery layers with a full-width value to expose any misalignment.
    let resistances = [(36, -256), (37, -200), (39, -90), (41, 128), (43, 200), (45, 255)];
    let immunity = [(187, 300), (189, 511), (190, 512), (191, 513), (192, 900), (193, 1023)];
    let direct = resistances.into_iter().chain(immunity).map(|(id, value)| (id, 0, value));
    let mastery = [166, 203, 206, 207, 209, 212, 213, 342, 343, 344, 345, 346, 347, 348]
        .map(|id| (id, 0x8000 + id, -17));
    let triggers = [195, 196, 197, 198, 199, 201].map(|id| (id, (400 << 6) | 7, 25));
    for (state, entries) in [
        (3, direct.collect::<Vec<_>>()),
        (4, mastery.into_iter().chain([(360, 0xffff, 0x1234_5678)]).collect()),
        (5, triggers.into()),
    ] {
        let mut list = StatList::new(0, 0, 0, 42);
        list.state = state;
        let mut stats = Vec::new();
        for (id, param, value) in entries {
            list.set_stat(id, value, param as u16);
            stats.push(StateStat { stat: id as u16, param, value });
        }
        unit.set(rules, state, true);
        unit.lists.push(list);
        expected.push((state as u8, Some(stats)));
    }

    // The writer reads gameplay rows. Decode independently with the
    // admission table and require exact frame and list boundaries.
    let check = |packet: &[u8], message: StateMessage| {
        let width = |id| bootstrap::state_stat_send_width(fields, id);
        let (decoded, size) = decode_state_message(packet, width).unwrap();
        assert_eq!(size, packet.len());
        assert_eq!(decoded, message);
        assert_eq!(decoded.to_server_message(width).unwrap().encode(), packet);
    };
    let deltas = states::delta_packets(0, 42, &unit, rules);
    assert_eq!(deltas.len(), expected.len());
    for (packet, (state, stats)) in deltas.iter().zip(&expected) {
        check(packet, StateMessage::Set { unit_type: 0, unit_id: 42, state: *state, stats: stats.clone().unwrap() });
    }
    check(&states::list_packet(0, 42, &unit, rules), StateMessage::All { unit_type: 0, unit_id: 42, states: expected });
}

#[test]
fn native_d2r_stats_installed_admission_states_and_loot_agree() {
    let paths: Vec<_> = ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter()
        .filter_map(std::env::var_os)
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    if paths.is_empty() {
        eprintln!("skipped: no native D2R extraction or installation configured");
        return;
    }
    for path in paths {
        eprintln!("checking native stats in {}", path.display());
        let mut data = DataSource::open_native_d2r(&path).unwrap();
        let (mut fields, admission) = read_for_admission(&mut data).unwrap();
        assert!(admission.roster_level.is_some());
        assert!(admission.saved_vitals.is_some());
        assert!(bootstrap::qualified_alignment_width(&fields).is_some());
        let schema = SavedStatSchema::from_admission_table(&fields, admission).unwrap();
        let [text, types, weapons, armor, misc] = [
            "itemstatcost.txt",
            "itemtypes.txt",
            "weapons.txt",
            "armor.txt",
            "misc.txt",
        ]
        .map(|file| read_excel(&mut data, file).unwrap());
        let native = TxtSaveTables::from_d2r(&text, &types, [&weapons, &armor, &misc]).unwrap();
        let mut gameplay = |member| data.read_gameplay(member).unwrap().unwrap().bytes;
        let states = StateRules::parse(&gameplay(STATES_MEMBER), &gameplay(BIN_MEMBER)).unwrap();
        check_state_messages(&fields, &states);
        let loot = LootData::load(&mut data).unwrap();
        let trade = loot.item_save.as_ref().unwrap();
        assert_eq!(fields.rows.len(), 368);
        assert_eq!(loot.tables.stat_save.len(), 368);
        assert_eq!(loot.tables.stat_costs.len(), 368);
        assert_eq!(states.stats.len(), 368);
        assert_eq!(trade.stat_id("passive_mastery_gethit_rate"), Some(212));
        assert_eq!(trade.stat_id("passive_mastery_attack_speed"), Some(213));
        assert_eq!(trade.stat_id("heraldtier"), Some(367));

        for (index, row) in text.records().into_iter().enumerate() {
            let id = index as u16;
            let saved = native.stat(id).unwrap();
            let item = trade.stat_encoding(u32::from(id)).unwrap();
            let cost = &loot.tables.stat_save[index];
            assert_eq!(trade.stat_id(text.get(row, "Stat")), Some(u32::from(id)));
            assert_eq!(
                schema.widths(u32::from(id)),
                Some((saved.csv_bits, saved.csv_param))
            );
            let layout = (saved.save_bits, saved.save_add, saved.save_param_bits);
            assert_eq!(
                (item.save_bits, item.save_add, item.save_param_bits),
                layout,
                "trade stat {id}"
            );
            assert_eq!(
                (
                    u32::from(cost.save_bits),
                    i64::from(cost.save_add),
                    cost.save_param_bits as u32
                ),
                layout,
                "loot stat {id}"
            );
            assert_eq!(u32::from(cost.val_shift), saved.val_shift);
            assert_eq!(cost.val_shift, loot.tables.stat_costs[index].val_shift);
            let wire = (
                text.int(row, "Send Bits") as u8,
                text.int(row, "Send Param Bits") as u8,
                text.int(row, "Signed") != 0,
            );
            let stat = states.stats[index];
            assert_eq!(
                (stat.bits, stat.param_bits, stat.signed),
                wire,
                "state stat {id}"
            );
            assert_eq!(
                (cost.send_bits, cost.send_param_bits, cost.signed()),
                wire,
                "loot stat {id}"
            );
            let width = bootstrap::state_stat_send_width(&fields, id);
            assert_eq!(
                width.map(|w| (w.bits, w.param_bits, w.signed)),
                (wire.0 != 0).then_some(wire),
                "character stat {id}"
            );
        }

        for id in [36, 37, 39, 41, 43, 45] {
            let cost = &loot.tables.stat_save[id];
            assert_eq!((cost.save_bits, cost.save_add, cost.send_bits), (9, 200, 9));
        }
        for id in [166, 342, 343, 344, 345, 346, 347, 348] {
            assert_eq!(states.stats[id].param_bits, 16);
        }
        for (id, bits) in [
            (31, 11),
            (48, 8),
            (49, 9),
            (50, 6),
            (51, 10),
            (52, 8),
            (53, 9),
            (54, 8),
            (55, 9),
            (56, 8),
            (57, 10),
            (58, 10),
            (59, 9),
            (72, 9),
            (73, 8),
            (187, 10),
            (194, 4),
            (356, 2),
            (365, 6),
            (366, 8),
        ] {
            assert_eq!(loot.tables.stat_save[id].save_bits, bits, "stat {id}");
        }
        assert_eq!(loot.tables.stat_save[112].save_add, -1);
        assert_eq!(loot.tables.stat_save[204].save_param_bits, 16);
        assert!(data.later_report().notes().is_empty());

        for (id, column, wrong) in [
            (36, "Save Bits", "8"),
            (39, "Save Add", "50"),
            (43, "Signed", "0"),
            (45, "Send Bits", "8"),
            (166, "Send Param Bits", "0"),
            (187, "Save Bits", "9"),
            (189, "Send Bits", "9"),
            (190, "Signed", "1"),
            (191, "Save Add", "1"),
            (192, "Save Param Bits", "1"),
            (193, "ValShift", "1"),
            (195, "Send Param Bits", "8"),
            (212, "Stat", "passive_mastery_attack_speed"),
            (213, "Send Param Bits", "8"),
            (348, "Send Param Bits", "8"),
            (51, "Save Bits", "9"),
            (72, "Save Bits", "8"),
        ] {
            let col = fields.col(column).unwrap();
            let original = std::mem::replace(&mut fields.rows[id][col], wrong.to_owned());
            assert!(check_native_layout(&fields).is_err(), "stat {id} {column}");
            fields.rows[id][col] = original;
        }
    }
}
