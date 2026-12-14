//! Ordinary Attack timing through the player's action and end timers.

use super::inventory_moves::{LOOT_SEED, carry, equipped, install_arms, loot_area, loot_data};
use super::*;
use crate::item::affix::ModList;
use crate::item::ground::Loot;
use crate::item::walk::WalkAction;

const IAS: u32 = 93;

fn game(class: u8) -> Game {
    let mut client = archer_client(0xFFFF, 0).client;
    client.class = class;
    client.room = Some(1);
    Game { clients: vec![client], ..Default::default() }
}

/// The save carries the glove modifier. Loading reconstructs the axe's signed attack rate.
fn saved_axe(ias: i32) -> Area {
    let data = loot_data();
    let mut source = Loot::new(data.clone(), LOOT_SEED);
    carry(&mut source, b"axe ", equipped(4));
    if ias != 0 {
        carry(&mut source, b"lgl ", |item| {
            equipped(10)(item);
            item.mods = vec![ModList { state: 0, flags: 0x40, stats: vec![(IAS << 16, ias)] }];
        });
    }
    let list = source.carried_item_list(0);
    let records = d2_save::item_save::read_item_list(&list, &mut 0, data.item_save.as_ref().unwrap()).unwrap();
    let mut loot = Loot::new(data, LOOT_SEED);
    loot.inventory(0).class_id = Some(0);
    loot.inventory(0).expansion = true;
    let placed = loot.restore_loaded(0, &records, 0, ARCHER_GUID);
    loot.end_frame();
    assert_eq!(placed.len(), 1 + usize::from(ias != 0));
    assert!(loot.restored_items_match(0, &placed, &records, &list));
    let mut area = area_with_zombie();
    area.st.units[0].set(stat::STRENGTH, 40);
    area.st.loot = Some(loot);
    install_arms(&mut area);
    area
}

fn check_swing(area: &mut Area, unit: bool, record: &[u8; 7], speed: i32, marker: u32, end: u32) {
    let start = area.st.frame;
    let player = &area.st.units[0];
    assert_eq!(area.st.combat.current_skill[&0], skill::ATTACK);
    assert_eq!(player.target, unit.then_some(1));
    assert!(player.anim.record.name.starts_with(record));
    assert_eq!(player.anim.speed, speed);
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE), (start + marker) as i32);
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_END_ANIM), (start + end) as i32);
    for elapsed in 1..=end {
        assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
        // Ordinary Attack rolls and drains damage at the marker, never at startup.
        assert!(area.st.units[0].combat_queue.is_empty());
        assert_eq!(
            area.st.events.iter().filter(|e| matches!(e, Event::Hit { attacker: 0, victim: 1, .. })).count(),
            usize::from(unit && elapsed > marker),
        );
        area.st.frame += 1;
        area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
    }
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
    let hits: Vec<_> = area.st.events.iter().filter_map(|event| match event {
        Event::Hit { frame, attacker: 0, victim: 1, .. } => Some(*frame),
        _ => None,
    }).collect();
    assert_eq!(hits, unit.then_some(start + marker).as_slice());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn saved_axe_times_point_and_unit_attacks_from_the_same_record() {
    let game = game(0);
    // The axe starts two frames into Attack1. Rate 90 gains 17 from 20 IAS.
    for (ias, speed, marker, end) in [(0, 230, 9, 16), (20, 273, 8, 14)] {
        for unit in [false, true] {
            let mut area = saved_axe(ias);
            area.select_skill(0, skill::ATTACK, true);
            if unit {
                area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
            } else {
                area.player_skill_at(&game, 0, 110, 100);
            }
            let player = &area.st.units[0];
            assert_eq!((player.stat(stat::ATTACKRATE), player.stat(IAS)), (90, ias));
            let record = &player.anim.record;
            assert_eq!((record.frames, record.speed, record.flags[10]), (16, 256, 1));
            check_swing(&mut area, unit, b"AMA11HS", speed, marker, end);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn repeated_attack_replaces_the_point_or_unit_target_before_the_marker() {
    let game = game(0);
    for unit in [false, true] {
        let mut area = saved_axe(0);
        area.select_skill(0, skill::ATTACK, true);
        for target in [!unit, unit] {
            area.st.frame += 1;
            if target {
                area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
            } else {
                area.player_skill_at(&game, 0, 110, 100);
            }
            assert_eq!(area.st.units[0].target, target.then_some(1));
        }
        check_swing(&mut area, unit, b"AMA11HS", 230, 9, 16);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn saved_axe_only_keeps_a_targetable_dying_monster_for_the_marker() {
    const TARGETABLE: u32 = 2;
    let game = game(0);
    for (mode, targetable, keeps_target) in [(mode::DEATH, true, true), (mode::DEATH, false, false), (mode::DEAD, true, false)] {
        let mut area = saved_axe(0);
        area.select_skill(0, skill::ATTACK, true);
        area.st.units[1].mode = mode;
        area.st.units[1].set(stat::HITPOINTS, 0);
        if !targetable {
            crate::monster::live::ai_view::clear_unit_flags(&mut area.st, 1, TARGETABLE);
        }
        assert!(area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_none());
        check_swing(&mut area, keeps_target, b"AMA11HS", 230, 9, 16);
        assert!(!area.st.events.iter().any(|e| matches!(e, Event::Kill { .. })));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn canceled_offhand_approach_leaves_the_primary_swing_next() {
    // The physical right axe contributes zero and the left dagger +20. Both orders
    // add (0 + 20) / 2 - 0 to the selected primary's rate, with no frame bonus.
    for (primary, record, rate, speed, marker, end) in [
        (0, b"BAA11JS", 100, 281, 7, 15),
        (1, b"BAA11ST", 120, 332, 6, 13),
    ] {
        for unit in [false, true] {
            let mut game = game(4);
            let (mut area, ids) = loot_area(&[(b"hax ", |i| equipped(4)(i)), (b"dgr ", |i| equipped(5)(i))]);
            area.st.units[0].class = 4;
            area.st.units[0].class_id = 4;
            area.st.loot.as_mut().unwrap().inventory(0).primary_weapon = Some(ids[primary]);
            item_bridge::sync_arms(&mut area.st, 0);
            area.st.units[1].pos = (110, 100);
            let order = area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).unwrap();
            assert_eq!(order.action, WalkAction::Skill { id: skill::LEFT_HAND_SWING, left: true });
            area.st.units[1].room = None;
            area.retry_interact(&mut game, order);
            assert!(!area.st.combat.current_skill.contains_key(&0));
            assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE), 0);
            area.st.units[1].room = Some(1);
            if unit {
                let order = area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).unwrap();
                area.st.units[1].pos = (102, 100);
                area.retry_interact(&mut game, order);
            } else {
                area.player_skill_at(&game, 0, 110, 100);
            }
            assert_eq!(area.with_ctx(|ctx| ctx.active_weapon_guid(0)), Some(ids[primary]));
            assert_eq!(area.st.units[0].stat(stat::ATTACKRATE), rate);
            check_swing(&mut area, unit, record, speed, marker, end);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn standalone_attack_uses_the_profile_or_the_unarmed_fixture() {
    let game = game(0);
    let mut area = area_with_zombie();
    equip(&mut area, item(shared(), b"axe", WEAPON_GUID, &[]), None);
    area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
    assert_eq!(area.st.units[0].stat(stat::ATTACKRATE), 100);
    check_swing(&mut area, true, b"AMA11HS", 230, 9, 16);

    let mut area = area_with_zombie();
    area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
    check_swing(&mut area, true, b"AMA1HTH", 256, 7, 12);
}
