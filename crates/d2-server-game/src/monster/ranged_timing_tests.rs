//! Ranged launch clocks with carried equipment and standalone combat arms.

use super::inventory_moves::{LOOT_SEED, carry, equipped, install_arms, loot_data};
use super::*;
use crate::item::affix::ModList;
use crate::item::ground::Loot;

const IAS: u32 = 93;
const BARBARIAN: i32 = 4;

/// Pass the generated equipment through the save codec and the admission comparison before
/// installing combat arms. In particular, the weapon's base attack rate is omitted from the save.
fn loaded(class: i32, slots: &[(&[u8; 4], u8)], ias: i32) -> (Area, Game) {
    let data = loot_data();
    let mut source = Loot::new(data.clone(), LOOT_SEED);
    source.inventory(0).class_id = Some(class);
    source.inventory(0).expansion = true;
    for &(code, loc) in slots {
        carry(&mut source, code, |item| {
            equipped(loc)(item);
            if code == b"jav " || code == b"aqv " {
                item.set(cstat::QUANTITY, 20);
            }
        });
    }
    if ias != 0 {
        carry(&mut source, b"lgl ", |item| {
            equipped(10)(item);
            item.mods = vec![ModList { state: 0, flags: 0x40, stats: vec![(IAS << 16, ias)] }];
        });
    }
    let list = source.carried_item_list(0);
    let records = d2_save::item_save::read_item_list(&list, &mut 0, data.item_save.as_ref().unwrap()).unwrap();
    let mut loot = Loot::new(data, LOOT_SEED);
    loot.inventory(0).class_id = Some(class);
    loot.inventory(0).expansion = true;
    let restored = loot.restore_loaded(0, &records, 0, ARCHER_GUID);
    assert_eq!(restored.len(), slots.len() + usize::from(ias != 0));
    let _ = loot.updated_item_messages(0, ARCHER_GUID);
    loot.finish_item_updates();
    assert!(loot.restored_items_match(0, &restored, &records, &list));

    let mut client = archer_client(0xFFFF, 0).client;
    client.class = class as u8;
    client.room = Some(1);
    let game = Game { clients: vec![client], ..Default::default() };
    let mut area = area_with_zombie();
    area.st.combat.level_id = 2;
    area.st.units[0].class = class;
    area.st.units[0].class_id = class;
    area.st.loot = Some(loot);
    install_arms(&mut area);
    area.sync_players_in(&game);
    assert_eq!(area.st.units[0].stat(IAS), ias);
    (area, game)
}

fn check_launch(area: &mut Area, skill_id: i32, speed: i32, marker: u32, end: u32) {
    let start = area.st.frame;
    assert_eq!(area.st.combat.current_skill[&0], skill_id);
    assert_eq!(area.st.units[0].anim.speed, speed);
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE), (start + marker) as i32);
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_END_ANIM), (start + end) as i32);
    for _ in 0..marker {
        assert!(area.st.combat.flights.is_empty());
        area.st.frame += 1;
        area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
    }
    let launches: Vec<_> = area.st.combat.events.iter().filter_map(|event| match event {
        MissileEvent::Launch { frame, owner: 0, missile, quantity, .. } => Some((*frame, *missile, *quantity)),
        _ => None,
    }).collect();
    let missile = if skill_id == skill::ATTACK { missile::ARROW } else { 1 };
    assert_eq!(launches, [(start + marker, missile, 19)]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn saved_bow_and_javelin_launch_on_the_point_and_unit_markers() {
    // Short bow: 100 - 5, marker 6 of 14. Javelin: 100 + 10, marker 9 of 16.
    // 20 IAS truncates to 17, 40 IAS gives 30 before scaling the installed speed of 256.
    for unit in [false, true] {
        for (skill_id, ias, speed, marker, end) in [
            (skill::ATTACK, 0, 243, 7, 15),
            (skill::ATTACK, 20, 286, 6, 13),
            (skill::ATTACK, 40, 320, 5, 12),
            (skill::THROW, 0, 281, 9, 15),
            (skill::THROW, 40, 358, 7, 12),
        ] {
            let (mut area, game) = if skill_id == skill::ATTACK {
                loaded(0, &[(b"sbw ", 4), (b"aqv ", 5)], ias)
            } else {
                loaded(0, &[(b"jav ", 4)], ias)
            };
            assert_eq!(area.st.units[0].stat(stat::ATTACKRATE), if skill_id == skill::ATTACK { 95 } else { 110 });
            area.select_skill(0, skill_id, true);
            if unit {
                area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
            } else {
                area.player_skill_at(&game, 0, 110, 100);
            }
            check_launch(&mut area, skill_id, speed, marker, end);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ranged_attack_and_throw_filter_dying_targets_before_release() {
    const TARGETABLE: u32 = 2;
    for skill_id in [skill::ATTACK, skill::THROW] {
        for (mode, targetable, keeps_target) in [(mode::DEATH, true, true), (mode::DEATH, false, false), (mode::DEAD, true, false)] {
            let (mut area, game) = if skill_id == skill::ATTACK {
                loaded(0, &[(b"sbw ", 4), (b"aqv ", 5)], 0)
            } else {
                loaded(0, &[(b"jav ", 4)], 0)
            };
            area.st.units[1].mode = mode;
            area.st.units[1].set(stat::HITPOINTS, 0);
            if !targetable {
                crate::monster::live::ai_view::clear_unit_flags(&mut area.st, 1, TARGETABLE);
            }
            area.st.combat.sorc.cursor.insert(0, (92, 99));
            let mut path = DynamicPath::new_player(100, 100, area.map().room_at(100, 100), 2);
            path.set_sp1(108, 97);
            area.mirror_player_path(0, &path);
            area.select_skill(0, skill_id, true);
            assert!(area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_none());
            assert_eq!(area.st.units[0].target, keeps_target.then_some(1));
            if skill_id == skill::ATTACK {
                check_launch(&mut area, skill_id, 243, 7, 15);
            } else {
                check_launch(&mut area, skill_id, 281, 9, 15);
            }
            let flight = area.st.combat.flights.values().next().unwrap();
            assert_eq!(flight.sp1, if keeps_target { area.st.units[1].pos } else { (108, 97) });
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn bow_release_rechecks_the_player_and_uses_retained_sp1_after_departure() {
    for (leave, sp1, expected) in [
        (false, [100, 100], Some((96, 104))),
        (true, [100, 100], Some((101, 101))),
        (true, [108, 97], Some((108, 97))),
        (true, [0, 97], None),
    ] {
        let (mut area, mut game) = loaded(0, &[(b"sbw ", 4), (b"aqv ", 5)], 0);
        let mut observer = observer_client(0xFFFF);
        observer.client.room = Some(observer.room);
        game.clients.push(observer.client);
        let target = area.add_player(&game, &observer_spec(), &[]);

        // The last walk superseded a point cast. A unit attack leaves that walk's SP1 intact.
        area.st.combat.sorc.cursor.insert(0, (92, 99));
        let mut path = DynamicPath::new_player(100, 100, area.map().room_at(100, 100), 2);
        path.set_sp1(sp1[0], sp1[1]);
        area.mirror_player_path(0, &path);
        game.clients[0].unit.as_mut().unwrap().path_sp1 = Some((sp1[0].into(), sp1[1].into()));
        area.select_skill(0, skill::ATTACK, true);
        area.player_attack(&game, 0, UNIT_PLAYER, OBSERVER_GUID);
        assert_eq!(area.st.units[0].target, Some(target));
        let marker = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
        assert_eq!(marker, area.st.frame as i32 + 7);
        if leave {
            area.remove_player(1);
        }
        for frame in area.st.frame as i32 + 1..=marker {
            assert!(area.st.combat.flights.is_empty());
            area.st.frame = frame as u32;
            area.dispatch_timer_families(frame, &[TimerFamily::Player]);
        }
        assert_eq!(area.st.units[0].target, (!leave).then_some(target));
        let combat = &area.st.combat;
        let arrows = combat.arms[&0].other.as_ref().unwrap().stat(cstat::QUANTITY);
        assert_eq!(arrows, if expected.is_some() { 19 } else { 20 });
        assert_eq!(combat.flights.len(), usize::from(expected.is_some()));
        if let Some(aim) = expected {
            let flight = combat.flights.values().next().unwrap();
            assert_eq!(flight.missile, missile::ARROW);
            assert_eq!((flight.sp1, flight.direction), (aim, direction((100, 100), aim)));
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn double_throw_keeps_the_path_point_across_both_releases_after_target_loss() {
    for (lost_at, point) in [(0, [108, 97]), (1, [108, 97]), (0, [0, 97]), (1, [0, 97]), (2, [108, 97])] {
        let (mut area, _) = loaded(BARBARIAN, &[(b"jav ", 4), (b"jav ", 5)], 0);
        area.st.combat.set_player_skill(0, 140, 1);
        area.st.combat.sorc.cursor.insert(0, (92, 99));
        area.st.units[0].path.walk_target = point;
        area.st.units[0].set(cstat::MANA, 6 << 8);
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| ctx.start_skill(0, Some(1), 140, &arms));
        area.st.units[1].mode = mode::DEAD;
        let mut expected = Vec::new();
        for marker in 0..2 {
            if marker == lost_at {
                area.with_ctx(|ctx| ctx.free_unit(1));
            }
            let due = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
            assert!(due > area.st.frame as i32);
            area.st.frame = due as u32;
            area.dispatch_timer_families(due, &[TimerFamily::Player]);
            assert_eq!(area.st.combat.seq_data[&0], marker);
            assert_eq!(area.st.units[0].target, (marker < lost_at).then_some(1));
            if marker < lost_at {
                expected.push((102, 100));
            } else if point[0] != 0 {
                expected.push((108, 97));
            }
            let aims: Vec<_> = area.st.combat.flights.values().map(|f| f.sp1).collect();
            assert_eq!(aims, expected);
            // A valid missile type pays for its action even when the point prevents launch.
            assert_eq!(area.st.units[0].stat(cstat::MANA), (5 - marker) << 8);
        }
        let arms = &area.st.combat.arms[&0];
        let spent = [arms.weapon.as_ref(), arms.other.as_ref()].into_iter().flatten()
            .map(|w| 20 - w.stat(cstat::QUANTITY)).sum::<i32>();
        assert_eq!(spent, expected.len() as i32);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn double_throw_rechecks_the_active_weapon_before_paying_for_the_second_release() {
    use super::inventory_moves::on_cursor;
    use crate::item::pickup::Status;
    use d2_gs::item_commands::{BodyLoc::{LeftArm, RightArm}, GridCell, ItemCommand, ItemGuid, StoragePage};

    enum Change { RemoveBoth, SwapInSword, KeepOne }
    for change in [Change::RemoveBoth, Change::SwapInSword, Change::KeepOne] {
        let (mut area, mut game) = loaded(BARBARIAN, &[(b"jav ", 4), (b"jav ", 5)], 0);
        area.st.combat.set_player_skill(0, 140, 1);
        area.st.units[0].set(cstat::MANA, 6 << 8);
        let arms = area.st.combat.arms[&0].clone();
        let right = arms.weapon.as_ref().unwrap().guid;
        let left = arms.other.as_ref().unwrap().guid;
        area.st.loot.as_mut().unwrap().inventory(0).primary_weapon = Some(right);
        area.with_ctx(|ctx| ctx.start_skill(0, Some(1), 140, &arms));
        let release = |area: &mut Area| {
            let due = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
            assert!(due > area.st.frame as i32);
            area.st.frame = due as u32;
            area.dispatch_timer_families(due, &[TimerFamily::Player]);
        };
        release(&mut area);
        assert_eq!(area.st.combat.flights.len(), 1);
        assert_eq!(area.st.units[0].stat(cstat::MANA), 5 << 8);
        area.sync_players_out(&mut game);
        let mut apply = |area: &mut Area, command: ItemCommand| {
            assert_eq!(area.move_item(&mut game, 0, &command.encode()), Some(Status::Ok));
        };
        let expected = match change {
            Change::SwapInSword => {
                let sword = carry(area.st.loot.as_mut().unwrap(), b"ssd ", on_cursor(None));
                apply(&mut area, ItemCommand::SwapCursorWithBody { item: ItemGuid(sword), loc: LeftArm });
                Some(sword)
            }
            Change::RemoveBoth => {
                apply(&mut area, ItemCommand::UnequipToCursor { loc: LeftArm });
                apply(&mut area, ItemCommand::PlaceCursorItem {
                    item: ItemGuid(left), cell: GridCell { x: 0, y: 0 }, page: StoragePage::Inventory,
                });
                apply(&mut area, ItemCommand::UnequipToCursor { loc: RightArm });
                None
            }
            Change::KeepOne => {
                // A missing secondary hand falls back to the remaining javelin.
                apply(&mut area, ItemCommand::UnequipToCursor { loc: LeftArm });
                Some(right)
            }
        };
        assert_eq!(area.st.units[0].stat(cstat::MANA), 5 << 8);
        release(&mut area);
        assert_eq!(area.st.combat.seq_data[&0], 1);
        assert_eq!(area.with_ctx(|ctx| ctx.active_weapon_guid(0)), expected);
        let launched = matches!(change, Change::KeepOne);
        assert_eq!(area.st.combat.flights.len(), 1 + usize::from(launched));
        assert_eq!(area.st.units[0].stat(cstat::MANA), (5 - i32::from(launched)) << 8);
        let items = &area.st.loot.as_mut().unwrap().inventory(0).items;
        let quantity = |guid| items.iter().find(|i| i.guid == guid).unwrap().stat(cstat::QUANTITY);
        assert_eq!((quantity(right), quantity(left)), (19 - i32::from(launched), 20));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn throw_averages_only_usable_arms_before_clamping() {
    use crate::item::{body::FLAG_BROKEN, generate::flag::DISABLED};

    // The right javelin supplies +10. A usable left hand axe supplies zero, adjusting
    // 110 + 30 by (10 + 0) / 2 - 10 = -5. Apply both rate limits after that adjustment.
    for (flags, bonus, speed, marker, end) in [
        (0, 0, 345, 7, 12),
        (DISABLED, 0, 358, 7, 12),
        (FLAG_BROKEN, 0, 358, 7, 12),
        (0, 80, 448, 6, 10),
        (0, -130, 38, 61, 108),
    ] {
        let (mut area, game) = loaded(BARBARIAN, &[(b"jav ", 4), (b"hax ", 5)], 40);
        let inv = area.st.loot.as_mut().unwrap().inventory(0);
        inv.items.iter_mut().find(|i| i.body_loc == 5).unwrap().flags |= flags;
        item_bridge::sync_arms(&mut area.st, 0);
        area.st.units[0].set_combat(stat::ATTACKRATE, bonus);
        area.st.combat.arms.get_mut(&0).unwrap().throw = shared().anim.record_or_default("AMTH1HT");
        area.select_skill(0, skill::THROW, true);
        area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
        check_launch(&mut area, skill::THROW, speed, marker, end);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn left_throw_uses_the_incoming_skill_and_the_physical_right_rate() {
    for (toggle, unit) in [(false, false), (false, true), (true, false), (true, true)] {
        let (mut area, game) = loaded(BARBARIAN, &[(b"hax ", 4), (b"jav ", 5)], 40);
        area.st.combat.current_skill.insert(0, skill::ATTACK);
        // Isolate rate selection from the class animation lookup with a 16-frame S4, marker 9.
        let rules = area.st.combat.rules.as_mut().unwrap();
        let row = &mut std::sync::Arc::make_mut(&mut rules.skills)[skill::LEFT_HAND_THROW as usize];
        if toggle {
            row.flags ^= 1 << 19;
        }
        let attack_rate = row.flags & (1 << 19) != 0;
        for record in &mut rules.druid.player_s4 {
            record.frames = 16;
            record.speed = 256;
            record.flags = [0; 144];
            record.flags[9] = 2;
        }
        area.select_skill(0, skill::LEFT_HAND_THROW, true);
        if unit {
            area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
        } else {
            area.player_skill_at(&game, 0, 110, 100);
        }
        assert_eq!(area.st.units[0].mode, pmode::SKILL4);
        if attack_rate {
            // Javelin active, hand axe on the right. 110 + 30 + (0 + 10) / 2 - 0 = 145.
            assert_eq!(area.st.units[0].stat(stat::ATTACKRATE), 110);
            assert_eq!(area.st.units[0].stat(cstat::MINDAMAGE), 1);
            check_launch(&mut area, skill::LEFT_HAND_THROW, 371, 7, 12);
        } else {
            check_launch(&mut area, skill::LEFT_HAND_THROW, 256, 9, 16);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn standalone_bow_still_uses_profile_speed() {
    let mut area = area_with_zombie();
    bow_setup(&mut area);
    assert_eq!(area.st.units[0].stat(stat::ATTACKRATE), 100);
    assert!(area.with_ctx(|ctx| ctx.bow_attack_with(0, 1, skill::ATTACK)));
    assert_eq!(area.st.units[0].anim.speed, 243);
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE), area.st.frame as i32 + 7);
}
