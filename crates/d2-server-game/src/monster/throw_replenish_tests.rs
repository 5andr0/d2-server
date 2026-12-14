//! Owner item stats and room equipment updates when a throw and refill coincide.

use super::super::amazon_summons::take_packets;
use super::*;
use d2_gs::item_commands::parse_item_stat;

#[derive(Clone, Copy, PartialEq)]
enum Stack {
    Intact,
    Worn,
    Last,
}

/// Stop just before the release marker. On the last throw the stored spare owns
/// the pending timer and moves into the throwing hand before that timer runs.
fn before_release(stack: Stack) -> (Area, Game, u32, u32) {
    let (mut area, mut game) = area_with_two_observers(100);
    strong(&mut area);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    let code = if stack == Stack::Worn { b"tax " } else { b"jav " };
    let thrown = carry(&mut loot, code, |i| {
        equipped(4)(i);
        i.set(cstat::DURABILITY, if stack == Stack::Worn { 1 } else { i.stat(cstat::MAXDURABILITY) });
        i.set(cstat::QUANTITY, if stack == Stack::Last { 1 } else { 19 });
        if stack != Stack::Last {
            i.set(cstat::ITEM_REPLENISH_QUANTITY, 50);
        }
    });
    let refilled = if stack == Stack::Last {
        carry(&mut loot, b"jav ", |i| {
            stored(0, 0, Some(18))(i);
            i.set(cstat::ITEM_REPLENISH_QUANTITY, 50);
            // Removing the spent stack clears this icon before the spare refills.
            i.flags |= flag::CURSOR;
        })
    } else {
        thrown
    };
    area.st.loot = Some(loot);
    install_arms(&mut area);
    area.select_skill(0, skill::THROW, true);
    area.player_skill_at(&game, 0, 110, 100);
    let release = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
    assert!(release > game.frame as i32);
    let release = release as u32;
    assert!(area.st.loot.as_mut().unwrap().refresh_quantity_at_rate(refilled, 50, release - 51));
    while game.frame + 1 < release {
        area.game_loop(&mut game).unwrap();
    }
    assert!(area.st.combat.events.is_empty());
    check_stats(&mut game, &[]);
    (area, game, thrown, refilled)
}

fn check_stats(game: &mut Game, expected: &[(u32, u16, u32)]) -> [Vec<Vec<u8>>; 3] {
    let packets = std::array::from_fn(|client| take_packets(game, client));
    for (client, stream) in packets.iter().enumerate() {
        let stats: Vec<_> = stream.iter().filter(|p| p[0] == 0x3E).map(|p| {
            let update = parse_item_stat(p).unwrap();
            (update.item.0, update.stat, update.value)
        }).collect();
        assert_eq!(stats, if client == 0 { expected } else { &[] }, "client {client}, frame {}", game.frame);
    }
    packets
}

fn check_stack(area: &Area, guid: u32, quantity: i32) {
    let weapon = area.st.combat.arms[&0].weapon.as_ref().unwrap();
    assert_eq!((weapon.guid, weapon.stat(cstat::QUANTITY)), (guid, quantity));
    assert_eq!(item(area, guid).stat(cstat::QUANTITY), quantity);
    assert_eq!(area.st.loot.as_ref().unwrap().replenish_timers[&guid], area.st.frame + 125);
    assert!(area.st.combat.direct.is_empty() && inventory(area).direct.is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn merged_throwing_stacks_pay_from_the_selected_arm_at_release() {
    use d2_gs::d2gs_messages::{ClientMessage, c2s};

    for (skill_id, code, left_button) in [(skill::THROW, b"jav ", true), (skill::LEFT_HAND_THROW, b"tax ", false)] {
        let (mut area, mut game) = area_with_two_observers(100);
        strong(&mut area);
        game.clients[0].class = 4;
        area.st.units[0].class = 4;
        area.st.units[0].class_id = 4;
        let mut loot = Loot::new(loot_data(), LOOT_SEED);
        // The first equipped weapon is primary even in the physical left slot.
        let last = |slot| move |i: &mut Item| {
            equipped(slot)(i);
            i.set(cstat::QUANTITY, 1);
            i.set(cstat::DURABILITY, i.stat(cstat::MAXDURABILITY));
        };
        let primary = carry(&mut loot, b"jav ", last(5));
        let secondary = carry(&mut loot, b"tax ", last(4));
        let worn = skill_id == skill::LEFT_HAND_THROW;
        let (stack, other) = if worn { (secondary, primary) } else { (primary, secondary) };
        let cursor = carry(&mut loot, code, |i| {
            on_cursor(Some(4))(i);
            i.set(cstat::DURABILITY, if worn { 1 } else { i.stat(cstat::MAXDURABILITY) });
        });
        area.st.loot = Some(loot);
        install_arms(&mut area);
        let max = item(&area, stack).stat(cstat::MAXDURABILITY);
        let merge = ClientMessage::StackItem(c2s::StackItem { cursor_item_id: cursor, item_id: stack });
        assert_eq!(area.move_item(&mut game, 0, &merge.encode()), Some(Status::Ok));
        if worn {
            assert!(max > 1);
            check_stats(&mut game, &[(stack, 72, 1), (stack, 70, 5)]);
        } else {
            check_stats(&mut game, &[(stack, 70, 5)]);
        }

        area.select_skill(0, skill_id, left_button);
        area.player_skill_at_hand(&game, 0, left_button, 110, 100);
        assert_eq!(area.st.combat.current_skill[&0], skill_id);
        let end = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_END_ANIM);
        assert!(end > area.st.frame as i32);
        while area.st.frame < end as u32 && area.st.combat.events.is_empty() {
            assert!(area.st.combat.direct.is_empty());
            area.st.frame += 1;
            area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
        }
        assert!(matches!(area.st.combat.events.as_slice(), [MissileEvent::Launch { owner: 0, quantity: 4, .. }]));
        assert!(area.st.combat.reloads.is_empty());
        assert_eq!(item(&area, stack).stat(cstat::QUANTITY), 4);
        assert_eq!(item(&area, other).stat(cstat::QUANTITY), 1);
        assert_eq!(item(&area, stack).stat(cstat::DURABILITY), max);
        flush_direct(&mut area.st, &mut game);
        if worn {
            check_stats(&mut game, &[(stack, 70, 4), (stack, 72, max as u32)]);
        } else {
            check_stats(&mut game, &[(stack, 70, 4)]);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn owner_sees_spend_then_refill_and_one_following_tick() {
    let (mut area, mut game, guid, _) = before_release(Stack::Intact);
    area.game_loop(&mut game).unwrap();
    check_stats(&mut game, &[(guid, 70, 18), (guid, 70, 19)]);
    check_stack(&area, guid, 19);
    for _ in 1..125 {
        area.game_loop(&mut game).unwrap();
    }
    check_stats(&mut game, &[]);
    area.game_loop(&mut game).unwrap();
    check_stats(&mut game, &[(guid, 70, 20)]);
    check_stack(&area, guid, 20);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn durability_restoration_follows_spend_before_refill() {
    let (mut area, mut game, guid, _) = before_release(Stack::Worn);
    let max = item(&area, guid).stat(cstat::MAXDURABILITY);
    assert!(max > 1);
    area.game_loop(&mut game).unwrap();
    check_stats(&mut game, &[(guid, 70, 18), (guid, 72, max as u32), (guid, 70, 19)]);
    check_stack(&area, guid, 19);
    assert_eq!(item(&area, guid).stat(cstat::DURABILITY), max);
    assert_eq!(area.st.combat.arms[&0].weapon.as_ref().unwrap().stat(cstat::DURABILITY), max);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn earlier_combat_flush_does_not_repeat_the_spend() {
    let (mut area, mut game, guid, _) = before_release(Stack::Intact);
    area.game_loop_with_objects(
        &mut game,
        &mut |_, _| Ok(()),
        &mut |_, _, _, _| {},
        &mut |area, game| {
            flush_direct(&mut area.st, game);
            check_stats(game, &[(guid, 70, 18)]);
            Ok(())
        },
        &mut |_, _| Ok(()),
        &mut |_, _, _| Ok(()),
    ).unwrap();
    check_stats(&mut game, &[(guid, 70, 19)]);
    check_stack(&area, guid, 19);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn reload_preserves_owner_direct_order_before_room_updates() {
    let (mut area, mut game, spent, spare) = before_release(Stack::Last);
    area.game_loop(&mut game).unwrap();
    let [owner, nearby, distant] = check_stats(&mut game, &[(spent, 70, 0), (spare, 70, 19)]);
    check_stack(&area, spare, 19);
    assert_eq!(inventory(&area).primary_weapon, Some(spare));
    let order: Vec<_> = owner.iter().map(|p| p[0]).filter(|op| matches!(*op, 0x3E | 0x3F | 0x9D)).collect();
    assert_eq!(order, [0x3E, 0x3F, 0x3E, 0x9D, 0x9D]);
    for stream in [&owner, &nearby] {
        let actions: Vec<_> = item_packets(stream).into_iter().map(|p| (p.item, p.action)).collect();
        assert_eq!(actions, [(spent, ItemAction::Unequip), (spare, ItemAction::Unknown14)]);
    }
    assert!(item_packets(&distant).is_empty());
    assert!(nearby.iter().chain(&distant).all(|p| p[0] != 0x3F));
}
