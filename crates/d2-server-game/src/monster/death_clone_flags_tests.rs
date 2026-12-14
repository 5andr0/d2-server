//! Death item flags before the first update pass and during recovery.

use super::inventory_moves::{ADDED, LOOT_SEED, TAKEN, carry, equipped, item_packets, loot_area, loot_data, move_packet, on_cursor};
use super::{ARCHER_GUID, archer_client};
use crate::egress::frame::Game;
use crate::item::cube::FLAG_MAGICAL;
use crate::item::drop_spot::open_area;
use crate::item::generate::{flag, stat};
use crate::item::ground::Loot;
use crate::item::pickup::Status;
use d2_items::items::{ItemAction, ItemMode};

const BODY: u32 = 0x55;
const BOUGHT: u32 = 2;
const RESTRICT: u32 = 0x4_0000;
const TRANSIENT: u32 = flag::RELOAD | BOUGHT | flag::IGNORE | flag::REMOVED | ADDED | TAKEN | flag::RESTORED | RESTRICT;
const CLONE_FLAGS: u32 = TRANSIENT | flag::NEW | flag::SERVER | FLAG_MAGICAL;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn corpse_clears_only_the_parent_and_recovery_reloads_the_same_socket_tree() {
    let (mut area, ids) = loot_area(&[
        (b"ssd ", |i| {
            equipped(4)(i);
            i.flags |= flag::SOCKETED;
            i.set(stat::ITEM_NUMSOCKETS, 1);
        }),
        (b"gpy ", |i| on_cursor(None)(i)),
    ]);
    let game = Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let (_, mut picker) = area.picker(&game, 0).unwrap();
    picker.level = 50;
    picker.strength = 100;
    picker.dexterity = 100;
    let loot = area.st.loot.as_mut().unwrap();
    assert_eq!(loot.socket_item(0, &move_packet(0x28, &[ids[1], ids[0]]), false), Status::Ok);
    loot.end_frame();
    let sword = &mut loot.inventory(0).items[0];
    sword.flags |= (TRANSIENT & !flag::REMOVED) | flag::NEW;
    sword.socketed[0].flags |= flag::RELOAD | flag::NEW;

    let out = loot.create_corpse_items(&mut area.st.map, 0, ARCHER_GUID, 0, BODY, (100, 100), Some(1), 0);
    let parent = &loot.corpses[0].inventory.items[0];
    let (sword, gem) = (parent.guid, parent.socketed[0].guid);
    assert_eq!(out.in_body, [(ids[0], sword, 4)]);
    assert!(!ids.contains(&sword) && !ids.contains(&gem) && sword != gem);
    assert_eq!(parent.flags & (CLONE_FLAGS | flag::SOCKETED), flag::SERVER | flag::SOCKETED);
    assert_eq!(parent.socketed[0].flags & CLONE_FLAGS, flag::SERVER | flag::RELOAD);
    let taken = item_packets(&loot.updated_item_packets(0, ARCHER_GUID));
    assert_eq!((taken[0].item, taken[0].action), (ids[0], ItemAction::Unequip));
    assert_eq!(taken[0].flags & CLONE_FLAGS, TRANSIENT | flag::NEW | FLAG_MAGICAL);

    // Saving before end_frame must already see a clean parent.
    let list = loot.corpse_item_list(BODY).unwrap();
    let records = d2_save::item_save::read_item_list(&list, &mut 0, loot.data.item_save.as_ref().unwrap()).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].flags & CLONE_FLAGS, 0);
    assert_eq!(records[0].socketed.len(), 1);
    assert_eq!(records[0].socketed[0].flags & CLONE_FLAGS, flag::RELOAD);

    // Recover in the same frame so ordinary frame cleanup cannot mask a stale removal.
    assert!(loot.equip_corpse_items(0, &picker, &picker.wearer(), BODY));
    let sent = item_packets(&loot.updated_item_packets(0, ARCHER_GUID));
    let equip = sent.iter().position(|p| p.item == sword).unwrap();
    assert_eq!((sent[equip].action, sent[equip].owner), (ItemAction::Equip, Some(ARCHER_GUID)));
    assert_eq!(sent[equip].flags & CLONE_FLAGS, flag::RELOAD);
    let child = &sent[equip + 1];
    assert_eq!((child.action, child.mode, child.item, child.owner), (ItemAction::ItemInSocket, Some(ItemMode::Socketed), gem, Some(sword)));
    assert_eq!(child.flags & CLONE_FLAGS, flag::RELOAD | flag::IGNORE);
    loot.end_frame();
    assert_eq!(loot.carried_item_list(0), list);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ground_fallbacks_clear_pending_flags_and_mark_only_the_sources() {
    for drop_all in [false, true] {
        let mut loot = Loot::new(loot_data(), LOOT_SEED);
        let mut map = open_area(1, (0, 0), 200);
        let hand = carry(&mut loot, b"buc ", |i| {
            on_cursor(None)(i);
            i.flags |= flag::RELOAD | TAKEN;
        });
        let out = if drop_all {
            carry(&mut loot, b"qui ", equipped(3));
            loot.drop_all_items(&mut map, 0, ARCHER_GUID, (100, 100), Some(1), 0)
        } else {
            // A class without a grid forces the cursor placement failure.
            loot.create_corpse_items(&mut map, 0, ARCHER_GUID, -1, BODY, (100, 100), Some(1), 0)
        };
        assert_eq!(out.dropped.len(), if drop_all { 2 } else { 1 });
        for (original, guid, ..) in out.dropped {
            let source = loot.inventory(0).removed.iter().find(|i| i.guid == original).unwrap();
            let pending = if original == hand { flag::RELOAD | TAKEN } else { flag::REMOVED };
            assert_eq!(source.flags & CLONE_FLAGS, pending | FLAG_MAGICAL | flag::SERVER);
            let index = loot.find(guid).unwrap();
            assert_eq!(loot.items[index].item.flags & CLONE_FLAGS, flag::SERVER);
            let sent = item_packets(&loot.item_packets(index));
            assert_eq!((sent[0].action, sent[0].item, sent[0].flags & CLONE_FLAGS), (ItemAction::DropToGround, guid, 0));
        }
    }
}
