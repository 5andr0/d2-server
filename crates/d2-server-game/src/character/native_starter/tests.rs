use std::num::NonZeroU32;

use d2_items::{
    d2r_item_codec::item_from_d2r,
    item_codec::{F_IDENTIFIED, F_STARTER, MODE_BELT, MODE_STORED, Stat},
};

use super::*;
use crate::{
    character::{live_world::LiveWorld, native_load::tests::native_paths, native_write::write_native, read_excel},
    data_source::DataRoot,
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    session::{ApplicationLoad, egress_frames::queue_load_into},
};

#[test]
fn new_character_names() {
    for name in ["Ab", "Star-born", "Moon_Beam", "Abcdefghijklmno"] {
        assert!(valid_name(name));
    }
    for name in ["", "A", "A1", "_Ab", "Ab-", "A-B_C", "A\0B", "Abcdefghijklmnop"] {
        assert!(!valid_name(name));
    }
}

#[test]
fn installed_classes_admit_with_charstats_and_starter_equipment() {
    for path in native_paths() {
        let mut source = DataSource::open_native_d2r(&path).unwrap();
        let tables = NativeTables::read(&mut source).unwrap();
        let classes = read_excel(&mut source, "charstats.txt").unwrap();
        let weapons = read_excel(&mut source, "weapons.txt").unwrap();
        let skills = read_excel(&mut source, "skills.txt").unwrap();
        assert_eq!(classes.records().len(), 8);
        assert_eq!(create(&mut source, "Test", 8, false, false, 1, 0).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        for (index, row) in classes.records().into_iter().enumerate() {
            let class = index as u8;
            let game = UploadGameSpec {
                char_name: "Star-born",
                expansion: true,
                hardcore: class & 1 != 0,
                difficulty: 0,
                ladder: class & 2 != 0,
                is_bnet: true,
            };
            let bytes = create(&mut source, game.char_name, class, game.hardcore, game.ladder, 123, 456).unwrap();
            let admission = NativeAdmission::from_network_save(&bytes, &game, 3, &tables).unwrap().unwrap();
            assert_eq!(admission.saved_class_and_level(), (class, 1));
            let save = admission.save();
            assert_eq!(save.encode_native(tables.save_tables()).unwrap(), bytes);
            let h = &save.head.header;
            assert_eq!((h.version, h.progression, h.map_seed, h.create_time, h.last_time), (105, 0, 123, 456, 456));
            assert_eq!(h.status & !(HARDCORE_STATUS | LADDER_STATUS), 0);
            assert_eq!(h.town, [0x80, 0, 0]);
            assert!(h.skill_keys.iter().all(|key| key.skill == u16::MAX && key.key == 0));
            assert!(save.head.quests.records.iter().all(|record| record.words == [0; 48]));
            assert!(save.head.waypoints.records.iter().all(|record| record.history == [0x102, 1, 0, 0, 0, 0, 0, 0]));
            assert!(save.items.trailing.is_empty());
            let demon = save.items.tail.as_ref().unwrap().demon.as_ref().unwrap();
            assert_eq!((demon.section_version, demon.present, demon.padding), (1, 0, 0));
            let player = admission.live_player(NonZeroU32::MIN).unwrap();
            let attr = |name| classes.int(row, name) as i32;
            assert_eq!(
                [player.strength, player.dexterity, player.energy, player.vitality],
                ["str", "dex", "int", "vit"].map(attr)
            );
            assert_eq!((player.stat_points, player.new_skills, player.gold, player.gold_bank), (0, 0, 0, 0));
            for (id, value) in [(6, attr("vit") + attr("hpadd")), (8, attr("int")), (10, attr("stamina"))] {
                for stat in [id, id + 1] {
                    let word = save.stats.stats.iter().find(|word| word.id == stat).unwrap();
                    assert_eq!(word.value, Some((value as u64) << 8));
                }
            }
            let skill = classes.get(row, "StartSkill");
            let right = if skill.is_empty() {
                0
            } else {
                let entry =
                    skills.records().into_iter().find(|r| skills.get(r, "skill").eq_ignore_ascii_case(skill)).unwrap();
                skills.int(entry, "*Id") as u16
            };
            assert_eq!(save.skills.ranks, [0; 30]);
            assert_eq!(h.selected_skills.iter().map(|s| s.skill).collect::<Vec<_>>(), [0, right, 0, 0]);
            assert!(h.selected_skills.iter().all(|s| s.item_index == 0));
            let items: Vec<_> = save
                .items
                .player
                .items
                .iter()
                .map(|r| item_from_d2r(&r.item, tables.save_tables()).unwrap().0)
                .collect();
            let mut expected = Vec::new();
            for slot in 1..=10 {
                let code = classes.get(row, &format!("item{slot}"));
                let count = classes.int(row, &format!("item{slot}count"));
                expected.extend(std::iter::repeat_n(code, count as usize));
            }
            assert_eq!(items.iter().map(|item| item.code_str()).collect::<Vec<_>>(), expected);
            let flags = F_IDENTIFIED | F_STARTER;
            assert!(items.iter().all(|item| item.flags & flags == flags && item.format == 101));
            let weapon = &items[0];
            assert_eq!((weapon.mode, weapon.body_loc), (MODE_EQUIP, 4));
            assert_eq!(h.preview_items[0].code, u32::from_le_bytes(weapon.code));
            let base = weapons.records().into_iter().find(|r| weapons.get(r, "code") == weapon.code_str()).unwrap();
            let ext = weapon.ext.as_ref().unwrap();
            assert_eq!(ext.max_dur, Some(weapons.int(base, "durability")));
            assert_eq!(ext.cur_dur, ext.max_dur);
            if weapons.int(base, "stackable") != 0 {
                assert_eq!(ext.quantity, Some(weapons.int(base, "maxstack") as u32));
            }
            if right == 0 {
                assert!(ext.lists[0].is_empty());
            } else {
                assert_eq!(ext.lists[0], [Stat { id: 107, param: u32::from(right), value: 1 }]);
            }
            if classes.get(row, "item2loc") == "larm" {
                assert_eq!((items[1].mode, items[1].body_loc), (MODE_EQUIP, 5));
                assert_eq!(h.preview_items[1].code, u32::from_le_bytes(items[1].code));
            }
            let belt: Vec<_> = items.iter().filter(|item| item.mode == MODE_BELT).map(|item| item.x).collect();
            assert_eq!(belt, [0, 1, 2, 3]);
            let pack: Vec<_> =
                items.iter().filter(|item| item.mode == MODE_STORED).map(|item| (item.page, item.x, item.y)).collect();
            assert_eq!(pack, [(1, 9, 3), (1, 9, 2)]);
        }
    }
}

#[test]
fn warlock_starter_survives_live_checkpoint_and_readmission() {
    for path in native_paths() {
        let root = DataRoot::native_d2r(path);
        root.share_reads();
        let mut source = root.open(true).unwrap();
        let tables = NativeTables::read(&mut source).unwrap();
        let game = UploadGameSpec {
            char_name: "Miasma",
            expansion: true,
            hardcore: false,
            difficulty: 0,
            ladder: false,
            is_bnet: true,
        };
        let bytes = create(&mut source, game.char_name, 7, false, false, 1, 123).unwrap();
        let mut admission = NativeAdmission::from_network_save(&bytes, &game, 3, &tables).unwrap().unwrap();
        let ApplicationLoad::ReadyGrouped(load) = admission.load_for_peer(NonZeroU32::MIN).unwrap() else {
            panic!("expected native load")
        };
        let player = admission.live_player(NonZeroU32::MIN).unwrap();
        let mut world = LiveWorld::create(&root, &player, 1).unwrap();
        let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        world
            .admit(peer, player.client.clone(), &player, &load, admission.load_priming_at(), &queue_load_into)
            .unwrap();
        let snapshot = world.save_state(peer);
        let checkpoint = write_native(admission.save(), &snapshot, &snapshot, 0, tables.save_tables()).unwrap();
        let reload = NativeAdmission::from_network_save(&checkpoint, &game, 3, &tables).unwrap().unwrap();
        assert_eq!(reload.save().items, admission.save().items);
        assert_eq!(reload.save().skills.ranks, [0; 30]);
        assert_eq!(reload.save().head.header.selected_skills[1].skill, 395);
    }
}
