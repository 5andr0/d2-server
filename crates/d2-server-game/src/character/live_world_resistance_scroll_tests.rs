//! Scroll bonuses on admission, use and a fresh game after saving.

use super::{LiveWorld, STAT_HITPOINTS, STAT_MAXHP, itemtail_tests::messages};
use crate::{
    character::CharacterAdmission,
    data_source::DataRoot,
    item::{
        generate::mode,
        item_save_replenish_tests::{installed, make_item},
        pickup::PAGE_INVENTORY,
    },
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    save_transfer::UploadGameSpec,
    session::{ApplicationLoad, queue_load_into},
};
use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_save::{save_header::checksum, save_sections::{QUEST_OFF, read_quests}};
use std::num::NonZeroU32;

const STATS: [u8; 4] = [39, 41, 43, 45];

fn check_resistances(world: &LiveWorld, packets: &[ServerMessage], sent: u8, effective: i32) -> usize {
    let player = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap();
    for stat in STATS.map(u32::from) {
        assert_eq!(player.stat(stat), effective);
        assert_eq!(player.base_stats().get(&stat).copied().unwrap_or(0), 0);
    }
    let indices: Vec<_> = packets.iter().enumerate().filter_map(|(i, packet)| {
        matches!(packet, ServerMessage::StatByte(update) if STATS.contains(&update.stat)).then_some(i)
    }).collect();
    assert_eq!(indices.len(), 4);
    let start = indices[0];
    let expected = STATS.map(|stat| ServerMessage::StatByte(s2c::StatByte { stat, value: sent }));
    assert_eq!(&packets[start..start + 4], &expected);
    start
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn resistance_scroll_nightmare_use_hell_rejoin_third_scroll_and_refusal() {
    let (data, tables) = installed();
    let path = std::env::var_os("D2_SERVER_TEST_DATA").unwrap();
    let root = DataRoot::legacy(&path);
    let name = "Winter";
    let empty = tables.empty_save(name, 0, true).unwrap();
    let stats = [(STAT_HITPOINTS, 50 << 8), (STAT_MAXHP, 50 << 8)];
    let mut bytes = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
    bytes[0x25] = 10;
    // Normal used its scroll. Nightmare and Hell have each received one.
    let mut words = [0x0180u16, 0x0300, 0x0500];
    for (bank, word) in words.iter().enumerate() {
        let offset = QUEST_OFF + 2 * (bank * 48 + 37);
        bytes[offset..offset + 2].copy_from_slice(&word.to_le_bytes());
    }
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    let id = NonZeroU32::new(1).unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    for (difficulty, initial, sent, effective) in [(1, 10, 20, 30), (2, 20, 30, 50), (2, 30, 0, 30)] {
        let spec = UploadGameSpec { char_name: name, expansion: true, hardcore: false, difficulty, ladder: false, is_bnet: false };
        let mut admission = CharacterAdmission::from_network_save(&bytes, &spec, &tables).unwrap().unwrap();
        let bootstrap = match admission.load_for_peer(id).unwrap() {
            ApplicationLoad::Ready(m) | ApplicationLoad::ReadyGrouped(m) | ApplicationLoad::ReadyQueued(m) => m,
            ApplicationLoad::Refused(error) => panic!("load refused: {error:?}"),
        };
        let player = admission.live_player(id).unwrap();
        let mut world = LiveWorld::create(&root, &player, 1).unwrap();
        world.admit(peer, player.client.clone(), &player, &bootstrap, admission.load_priming_at(), &queue_load_into).unwrap();
        let load = messages(&mut world, peer);
        let at = check_resistances(&world, &load, initial, i32::from(initial));
        assert!(load[..at].iter().any(|m| matches!(m, ServerMessage::Vitals(_))));
        assert!(load[at + 4..].iter().any(|m| matches!(m, ServerMessage::LoadAct(_))));

        let before = world.save_state(peer).quests.unwrap().1;
        let scroll = make_item(&data.tables, 500, b"tr2 ", mode::CONTAINER, PAGE_INVENTORY, 0);
        world.area.st.loot.as_mut().unwrap().inventory(0).items.push(scroll);
        let position = world.slots[0].as_ref().unwrap().walker.path.subtile().map(i32::from);
        world.use_stored_item(0, 500, position).unwrap();
        let packets = messages(&mut world, peer);
        let inventory = world.area.st.loot.as_mut().unwrap().inventory(0);
        if sent == 0 {
            assert_eq!(inventory.sound, Some(0x13));
            assert!(inventory.items.iter().any(|item| item.guid == 500));
            assert!(!packets.iter().any(|m| matches!(m.opcode(), 0x1d..=0x1f | 0x5d | 0x9d)));
            assert_eq!(world.save_state(peer).quests.unwrap().1, before);
            let unit = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap();
            assert_eq!(STATS.map(|stat| unit.stat(u32::from(stat))), [effective; 4]);
            continue;
        }
        assert!(!inventory.items.iter().any(|item| item.guid == 500));
        let at = check_resistances(&world, &packets, sent, effective);
        assert!(matches!(&packets[at + 4], ServerMessage::QuestItemState(q) if (q.quest, q.flags, q.state, q.value) == (0x21, 2, 0, 0)));
        assert!(matches!(&packets[at + 5], ServerMessage::ItemOwned(item) if (item.action, item.item_id, item.owner_id) == (5, 500, 1)));

        let mut after = before;
        after[37] |= 1 << 7;
        let save = world.save_state(peer);
        assert_eq!(save.quests, Some((difficulty, after)));
        admission.set_live_save(save);
        bytes = admission.network_save().unwrap().unwrap();
        words[usize::from(difficulty)] |= 1 << 7;
        assert_eq!(read_quests(&bytes).unwrap().map(|record| record[37]), words);
    }
}
