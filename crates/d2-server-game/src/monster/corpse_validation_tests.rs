//! Corpse recovery rechecks the picker's gear even on a refusal.

use super::*;
use crate::item::equip::body::{LEFT_ARM, RIGHT_ARM};
use d2_gs::d2gs_messages::{ServerMessage, s2c};

fn revive_with_full_grid(area: &mut Area) -> (Game, u32, u32) {
    strong(area);
    let mut game = game();
    area.player_death(0);
    area.sync_players_out(&mut game);
    let corpse = area.st.combat.corpses[0].guid;
    assert!(area.resurrect(&mut game, 0, 1));
    let loot = area.st.loot.as_mut().unwrap();
    let potion = carry(loot, b"hp1 ", stored(0, 0, None));
    for cell in 1..40 {
        carry(loot, b"hp1 ", stored(cell % 10, cell / 10, None));
    }
    loot.end_frame();
    (game, corpse, potion)
}

fn required_dexterity(bow: &Item) -> i32 {
    i32::from(loot_data().tables.item(bow.class_id).unwrap().req_dex())
}

/// Only the arrows fit on the first attempt. They still occupy their saved slot
/// while disabled and can be used as soon as the bow returns.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn partial_pickup_disables_arrows_until_a_dexterity_charm_qualifies_the_bow() {
    let (mut area, _) = loot_area(&[(b"lwb ", |i| equipped(RIGHT_ARM)(i)), (b"aqv ", |i| equipped(LEFT_ARM)(i))]);
    let (mut game, corpse, potion) = revive_with_full_grid(&mut area);
    let body = &area.st.loot.as_ref().unwrap().corpses[0].inventory;
    let bow = &body.items[body.at_body_loc(RIGHT_ARM).unwrap()];
    let required = required_dexterity(bow);
    let bow = bow.guid;
    let arrows = body.items[body.at_body_loc(LEFT_ARM).unwrap()].guid;
    area.st.units[0].set(stat::DEXTERITY, required - 1);
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    let inv = inventory(&area);
    assert_eq!(inv.sound, Some(0x17));
    assert_eq!(inv.updates, [(arrows, UPDATE_EQUIPPED)]);
    assert_eq!(inv.items[inv.at_body_loc(LEFT_ARM).unwrap()].guid, arrows);
    assert_ne!(item(&area, arrows).flags & flag::DISABLED, 0);
    assert!(inv.at_body_loc(RIGHT_ARM).is_none());
    let loot = area.st.loot.as_mut().unwrap();
    let remaining = &loot.corpses[0].inventory.items;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].guid, bow);
    let packets = loot.player_packets(0, ARCHER_GUID);
    assert_eq!(packets.iter().map(|p| p[0]).collect::<Vec<_>>(), [0x9D, 0x47, 0x48, 0x2C]);
    let sent = item_packets(&packets);
    assert_eq!(sent[0].item, arrows);
    assert_ne!(sent[0].flags & flag::DISABLED, 0);
    loot.end_frame();

    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x63, &[potion])), Some(Status::Ok));
    assert_eq!(item(&area, potion).mode, imode::BELT);
    let loot = area.st.loot.as_mut().unwrap();
    carry(loot, b"cm1 ", |charm| {
        stored(0, 0, None)(charm);
        charm.flags |= flag::IDENTIFIED;
        charm.mods.clear();
        charm.set(stat::DEXTERITY, 1);
    });
    loot.end_frame();
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    assert_eq!(area.st.units[0].stat(stat::DEXTERITY), required);
    assert_eq!(inventory(&area).updates, [(bow, UPDATE_EQUIPPED)]);
    assert_eq!(inventory(&area).primary_weapon, Some(bow));
    assert_eq!(item(&area, arrows).flags & flag::DISABLED, 0);
    assert_eq!(inventory(&area).sound, Some(SOUND_CORPSE_TAKEN));
    assert!(area.st.combat.corpses.is_empty());
    assert!(area.st.loot.as_ref().unwrap().corpses.is_empty());
}

/// A second suit of armor has nowhere to go. A change to the picker's dexterity
/// still withdraws and restores the equipped bow's bonus across attempts.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blocked_pickup_rechecks_equipment_and_refreshes_before_refusal() {
    let (mut area, _) = loot_area(&[(b"qui ", |i| equipped(3)(i))]);
    let (mut game, corpse, _) = revive_with_full_grid(&mut area);
    let loot = area.st.loot.as_mut().unwrap();
    let armor = loot.corpses[0].inventory.items[0].guid;
    carry(loot, b"qui ", equipped(3));
    let bow = carry(loot, b"lwb ", |i| {
        equipped(RIGHT_ARM)(i);
        i.set(stat::ITEM_MAGICBONUS, 7);
    });
    let required = required_dexterity(item(&area, bow));
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    assert_eq!(area.st.units[0].stat(stat::ITEM_MAGICBONUS), 7);
    let refresh = [
        ServerMessage::Relator1(s2c::Relator1 { unit_id: ARCHER_GUID, ..Default::default() }),
        ServerMessage::Relator2(s2c::Relator2 { unit_id: ARCHER_GUID, ..Default::default() }),
    ];
    let refusal = ServerMessage::PlaySound(s2c::PlaySound { unit_type: UNIT_PLAYER as u8, unit_id: ARCHER_GUID, sound: 0x17 });
    // The final refusal must refresh both clients even with no change in equipment state.
    for (dexterity, active) in [(required - 1, false), (required, true), (required, true)] {
        area.st.units[0].set(stat::DEXTERITY, dexterity);
        assert!(!inventory(&area).refresh);
        assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
        assert_eq!(item(&area, bow).flags & flag::DISABLED == 0, active);
        assert_eq!(inventory(&area).primary_weapon, active.then_some(bow));
        assert_eq!(area.st.units[0].stat(stat::ITEM_MAGICBONUS), if active { 7 } else { 0 });
        assert!(inventory(&area).updates.is_empty());
        let loot = area.st.loot.as_mut().unwrap();
        assert_eq!(loot.corpses[0].inventory.items[0].guid, armor);
        assert_eq!(loot.observer_packets(0, ARCHER_GUID, false), refresh.each_ref().map(ServerMessage::encode));
        let packets = loot.player_packets(0, ARCHER_GUID);
        assert_eq!(packets, [refresh[0].encode(), refresh[1].encode(), refusal.encode()]);
        loot.end_frame();
    }
}
