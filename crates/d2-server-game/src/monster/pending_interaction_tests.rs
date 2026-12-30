//! Interruption of pending player interactions by combat and spellcasting.

use super::*;
use super::skill_ass::AssEvent;
use crate::item::pickup::UNIT_ITEM;
use crate::item::walk::{WalkAction, WalkRequest};

fn game() -> Game {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(1);
    Game { clients: vec![client], ..Default::default() }
}

fn queue_object(area: &mut Area) -> WalkRequest {
    let request = WalkRequest::interact(0, skill_sor::UNIT_OBJECT, 0x99, false);
    area.st.pending_interacts.insert(0, request);
    request
}

fn hit(area: &mut Area, flags: u16) {
    let damage = Damage { result_flags: flags, ..Damage::default() };
    area.with_ctx(|ctx| ctx.player_get_hit(1, 0, &damage));
}

fn melee_area() -> Area {
    let zombie = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
    Area::new(crate::monster::live_tests::fixture_rules(), &game(), &[archer_spec()], &[zombie])
}

fn swing_timers(area: &Area) -> [i32; 2] {
    [EVENT_MODE_CHANGE, EVENT_END_ANIM].map(|kind| area.timers.pending_frame(TimerFamily::Player, &0, kind))
}

fn step_player(area: &mut Area) {
    area.st.frame += 1;
    area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
}

#[test]
fn basic_melee_rolls_once_on_either_action_marker() {
    let mut area = melee_area();
    area.st.units[1].set(stat::HITPOINTS, 100 << 8);
    for first in [1, 2] {
        // A stationary swing can start out of reach and connect if the target steps in.
        area.st.units[1].pos = (110, 100);
        area.st.units[0].seed = Seed::from_words(0, 1);
        area.player_attack(&game(), 0, UNIT_MONSTER, ZOMBIE_GUID);
        area.with_ctx(|ctx| {
            assert!(!ctx.st.combat.do_done.contains(&0));
            ctx.player_mode_event(0, 3, 5);
            assert_eq!(ctx.st.combat.seq_data[&0], 5);
            assert_eq!(ctx.u(0).seed, Seed::from_words(0, 1));
            assert!(ctx.u(0).combat_queue.is_empty());
            ctx.um(1).pos = (102, 100);
            let hp = ctx.u(1).stat(stat::HITPOINTS);
            ctx.player_mode_event(0, first, 6);
            let remaining = ctx.u(1).stat(stat::HITPOINTS);
            let seed = ctx.u(0).seed.clone();
            assert!(remaining < hp);
            assert_ne!(seed, Seed::from_words(0, 1));
            assert!(ctx.u(0).combat_queue.is_empty());
            ctx.player_mode_event(0, 3 - first, 7);
            assert_eq!(ctx.st.combat.seq_data[&0], 7);
            assert_eq!(ctx.u(0).seed, seed);
            assert_eq!(ctx.u(1).stat(stat::HITPOINTS), remaining);
            ctx.player_end_anim(0);
        });
    }
}

#[test]
fn repeated_attack_replaces_only_an_interruptible_swing() {
    let mut area = melee_area();
    let game = game();
    let attack = |area: &mut Area| {
        assert!(area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_none());
    };
    area.st.frame = 50;
    let seed = area.st.units[0].seed.clone();
    attack(&mut area);
    let [marker, end] = swing_timers(&area);
    assert!(marker > 52 && end > marker);

    step_player(&mut area);
    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, true));
    attack(&mut area);
    assert_eq!(swing_timers(&area), [marker, end]);
    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, false));
    step_player(&mut area);
    attack(&mut area);
    assert_eq!(swing_timers(&area), [marker + 2, end + 2]);

    // The superseded marker consumes no attack roll and the old end cannot cancel the new swing.
    while area.st.frame < (marker + 1) as u32 {
        step_player(&mut area);
    }
    assert_eq!(area.st.units[0].seed, seed);
    step_player(&mut area);
    assert_ne!(area.st.units[0].seed, seed);
    while area.st.frame < (end + 2) as u32 {
        assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
        step_player(&mut area);
    }
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
    assert_eq!(area.st.events.iter().filter(|e| matches!(e, Event::Hit { attacker: 0, victim: 1, .. })).count(), 1);
}

#[test]
fn melee_order_after_a_lethal_marker_restarts_the_swing_without_another_kill() {
    let mut area = melee_area();
    area.st.units[0].seed = Seed::from_words(0, 1);
    area.st.units[1].set(stat::HITPOINTS, 1 << 8);
    let attack = |area: &mut Area| {
        area.with_ctx(|ctx| assert!(ctx.player_attack_hand(0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_none()));
    };
    let start = area.st.frame as i32;
    attack(&mut area);
    let [marker, end] = swing_timers(&area);
    assert!(marker > start && end > marker);
    while area.st.frame < marker as u32 {
        step_player(&mut area);
    }
    assert_eq!(area.st.units[1].mode, mode::DEATH);
    let seed = area.st.units[0].seed.clone();
    attack(&mut area);
    assert_eq!(area.st.units[0].target, Some(1));
    let elapsed = marker - start;
    assert_eq!(swing_timers(&area), [marker + elapsed, end + elapsed]);
    assert!(!area.st.combat.do_done.contains(&0));
    while area.st.frame < (end + elapsed) as u32 {
        assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
        step_player(&mut area);
    }
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
    assert_ne!(area.st.units[0].seed, seed);
    assert_eq!(area.st.units[1].stat(stat::HITPOINTS), 0);
    assert_eq!(area.st.events.iter().filter(|e| matches!(e, Event::Kill { victim: 1, .. })).count(), 1);
    assert_eq!(area.st.events.iter().filter(|e| matches!(e, Event::Experience { unit: 0, .. })).count(), 1);
}

#[test]
fn melee_clears_a_corpse_at_start_even_when_it_died_during_approach() {
    for approach in [false, true] {
        let mut area = melee_area();
        let mut game = game();
        if approach {
            area.st.units[1].pos = (110, 100);
            let request = area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).unwrap();
            area.st.units[1].mode = mode::DEAD;
            area.st.units[1].pos = (102, 100);
            area.retry_interact(&mut game, request);
        } else {
            area.st.units[1].mode = mode::DEAD;
            area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
        }
        assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
        assert_eq!(area.st.units[0].target, None);
        let seed = area.st.units[0].seed.clone();
        area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
        assert!(area.st.combat.do_done.contains(&0));
        assert_eq!(area.st.units[0].seed, seed);
        assert!(!area.st.events.iter().any(|e| matches!(e, Event::Hit { attacker: 0, .. })));
    }
}

#[test]
fn basic_melee_interruption_spends_no_attack_roll() {
    let mut area = melee_area();
    let seed = area.st.units[0].seed.clone();
    let hp = area.st.units[1].stat(stat::HITPOINTS);
    area.player_attack(&game(), 0, UNIT_MONSTER, ZOMBIE_GUID);
    assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
    assert!(area.st.units[0].combat_queue.is_empty());
    assert!(area.player_move_gate(0, pmode::RUN));
    area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
    assert_eq!(area.st.units[0].seed, seed);
    assert_eq!(area.st.units[1].stat(stat::HITPOINTS), hp);
    assert!(!area.st.combat.do_done.contains(&0));
}

#[test]
fn basic_melee_retreat_and_removal_consume_the_marker() {
    for removed in [false, true] {
        let mut area = melee_area();
        let seed = area.st.units[0].seed.clone();
        let hp = area.st.units[1].stat(stat::HITPOINTS);
        area.player_attack(&game(), 0, UNIT_MONSTER, ZOMBIE_GUID);
        assert_eq!(area.st.units[0].seed, seed);
        if removed {
            area.st.combat.summon.freed.insert(1);
        } else {
            area.st.units[1].pos = (110, 100);
        }
        area.with_ctx(|ctx| {
            ctx.player_mode_event(0, 2, 0);
            assert!(ctx.st.combat.do_done.contains(&0));
            assert!(ctx.u(0).combat_queue.is_empty());
            if removed {
                assert_eq!(ctx.u(0).target, None);
                assert_eq!(ctx.u(0).seed, seed);
            } else {
                // A failed range check still runs offensive damage before queue disposal.
                assert_ne!(ctx.u(0).seed, seed);
            }
            let after = ctx.u(0).seed.clone();
            ctx.st.combat.summon.freed.remove(&1);
            ctx.um(1).pos = (102, 100);
            ctx.um(0).target = Some(1);
            ctx.player_mode_event(0, 1, 0);
            assert_eq!(ctx.u(0).seed, after);
            assert_eq!(ctx.u(1).stat(stat::HITPOINTS), hp);
            assert!(!ctx.st.events.iter().any(|e| matches!(e, Event::Hit { attacker: 0, .. })));
        });
    }
}

#[test]
fn basic_melee_skips_the_retained_slot_of_a_departed_player() {
    let mut area = hell_leech_area();
    area.st.units[1].pos = (102, 100);
    let seed = area.st.units[0].seed.clone();
    area.with_ctx(|ctx| ctx.melee_attack1(0, 1));
    area.remove_player(1);
    area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
    assert!(area.st.combat.do_done.contains(&0));
    assert_eq!(area.st.units[0].target, None);
    assert_eq!(area.st.units[0].seed, seed);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn basic_melee_form_queues_at_start_and_uses_the_newer_marker_roll() {
    let (mut area, _) = inventory_moves::loot_area(&[]);
    area.st.rules.states = super::sorc::installed_states().clone();
    area.with_ctx(|ctx| {
        ctx.set_state(0, 139, true); // Werewolf
        ctx.um(0).seed = Seed::from_words(0, 99);
        ctx.melee_attack1(0, 1);
        let queue = &ctx.u(0).combat_queue;
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].damage.hit_class, 1);
        assert_eq!(queue[0].damage.result_flags & 1, 0);
        let hp = ctx.u(1).stat(stat::HITPOINTS);
        ctx.um(0).seed = Seed::from_words(0, 1);
        ctx.player_mode_event(0, 1, 0);
        assert!(ctx.u(1).stat(stat::HITPOINTS) < hp);
        assert!(ctx.u(0).combat_queue.is_empty());
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn plain_melee_publishes_attack_and_rolls_concentration_for_every_class() {
    let mut game = game();
    let mut observer = observer_client(0xFFFF).client;
    observer.room = Some(1);
    game.clients.push(observer);
    for class in 0..=6 {
        let (mut area, _) = inventory_moves::loot_area(&[]);
        area.add_player(&game, &observer_spec(), &[]);
        area.st.units[0].class = class;
        area.st.units[0].class_id = class;
        area.st.units[0].do_update = false;
        area.st.combat.current_owner.insert(0, (skill::ATTACK, 99));
        assert!(area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_none());
        let player = &area.st.units[0];
        assert_eq!(player.mode, pmode::ATTACK1);
        assert_eq!(area.st.combat.current_skill[&0], skill::ATTACK);
        assert!(!area.st.combat.current_owner.contains_key(&0));
        assert!(player_parts(&area.st, &game, 0, player).mode.is_empty());
        let casts = player_parts(&area.st, &game, 1, player).mode;
        assert_eq!(casts.len(), 1);
        assert!(matches!(d2_gs::skill_casts::parse_cast(&casts[0]).unwrap().0,
            CastPacket::OnUnit { queued: false, unit_id: ARCHER_GUID, skill: 0, target_type: 1, target_id: ZOMBIE_GUID, .. }));

        area.with_ctx(|ctx| ctx.set_state(0, STATE_CONCENTRATION, true));
        let mut aura = StatList::new(8, 0, UNIT_PLAYER, ARCHER_GUID);
        aura.state = STATE_CONCENTRATION;
        aura.set_stat(cstat::SKILL_CONCENTRATION, 51, 0);
        area.st.units[0].states.attach(aura);
        area.st.units[0].seed = Seed::from_words(0, 50);
        let mut drawn = area.st.units[0].seed.clone();
        assert_eq!(drawn.draw_below(100), 50);
        assert!(!area.player_move_gate(0, pmode::RUN));
        assert_eq!(area.st.units[0].seed, drawn);
        area.with_ctx(|ctx| ctx.player_end_anim(0));
        assert!(!area.st.combat.current_skill.contains_key(&0));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn melee_orders_distinguish_shift_repeats_and_moving_target_reach() {
    let game = game();
    for (approach, stationary) in [(0x06, 0x07), (0x09, 0x0A), (0x0D, 0x0E), (0x10, 0x11)] {
        let (mut area, _) = inventory_moves::loot_area(&[]);
        area.st.combat.right_skill.insert(0, skill::ATTACK);
        area.st.units[1].pos = (110, 100);
        let pending = area.player_attack_hand(&game, 0, approach, UNIT_MONSTER, ZOMBIE_GUID).unwrap();
        assert_eq!(pending.action, WalkAction::Skill { id: skill::ATTACK, left: approach < 0x0D });
        assert!(area.st.units[0].combat_queue.is_empty());
        assert!(!area.st.combat.current_skill.contains_key(&0));
        area.st.pending_interacts.insert(0, pending);
        assert!(area.player_attack_hand(&game, 0, stationary, UNIT_MONSTER, ZOMBIE_GUID).is_none());
        assert!(!area.st.pending_interacts.contains_key(&0));
        assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
        assert!(area.st.units[0].combat_queue.is_empty());
        area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
        assert!(area.st.units[0].combat_queue.is_empty());
        assert!(!area.st.events.iter().any(|e| matches!(e, Event::Hit { attacker: 0, .. })));
    }

    // At four subtiles the footprint distance is two. Walking adds one to reach.
    let (mut area, _) = inventory_moves::loot_area(&[]);
    area.st.units[1].pos = (104, 100);
    area.st.units[1].mode = mode::NEUTRAL;
    assert!(area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_some());
    area.st.units[1].mode = mode::WALK;
    assert!(area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_none());
    assert_eq!(area.st.units[0].mode, pmode::ATTACK1);

    // A pike reaches the stationary target at the same distance.
    let mut area = area_with_zombie();
    equip(&mut area, item(shared(), b"pik", WEAPON_GUID, &[]), None);
    area.st.units[1].pos = (104, 100);
    area.st.units[1].mode = mode::NEUTRAL;
    assert!(area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_none());
    assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn loc_range_approaches_even_in_reach_unless_shift_is_held() {
    let game = game();
    let (mut area, _) = inventory_moves::loot_area(&[]);
    assert!(area.with_ctx(|ctx| HitHost::in_melee_range(ctx, 0, 1, 0)));
    // Isolate the loc range code on an otherwise ordinary, usable skill.
    let rows = std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills);
    rows[skill::ATTACK as usize].range = 4;
    let order = area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).unwrap();
    assert_eq!(order.action, WalkAction::Skill { id: skill::ATTACK, left: true });
    assert!(!area.st.combat.current_skill.contains_key(&0));
    assert!(area.player_attack_hand(&game, 0, 0x07, UNIT_MONSTER, ZOMBIE_GUID).is_none());
    assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn smite_approaches_before_casting_unless_shift_is_held() {
    use crate::item::walk;
    use inventory_moves::equipped;

    const SMITE: i32 = 97;
    for (opcode, approach) in [(0x06, true), (0x07, false)] {
        let mut game = game();
        game.clients[0].class = 3;
        let (mut area, _) = inventory_moves::loot_area(&[(b"ssd ", |i| equipped(4)(i)), (b"buc ", |i| equipped(5)(i))]);
        let player = &mut area.st.units[0];
        player.class = 3;
        player.class_id = 3;
        player.set(cstat::MANA, 100 << 8);
        item_bridge::sync_arms(&mut area.st, 0);
        area.st.combat.skill_levels.entry(0).or_default().insert(SMITE, 1);
        area.select_skill(0, SMITE, true);
        // The stationary zombie is three cells away on both axes.
        area.relocate_player(0, 99, 103);
        game.clients[0].unit.as_mut().unwrap().position = (99, 103);
        let order = area.player_attack_hand(&game, 0, opcode, UNIT_MONSTER, ZOMBIE_GUID);
        if approach {
            let request = order.unwrap();
            assert_eq!(request.action, WalkAction::Skill { id: SMITE, left: true });
            walk::start_skill(&mut area, &mut game, request);
            assert_eq!(area.st.units[0].mode, pmode::RUN);
            for _ in 0..32 {
                assert!(!area.st.combat.current_skill.contains_key(&0));
                let arrivals = walk::step(&mut area.st, &mut game);
                if !arrivals.is_empty() {
                    assert_eq!(arrivals, [request]);
                    area.retry_interact(&mut game, request);
                    break;
                }
            }
            assert!(area.with_ctx(|ctx| HitHost::in_melee_range(ctx, 0, 1, 0)));
        } else {
            assert!(order.is_none());
            assert_eq!(area.st.units[0].pos, (99, 103));
        }
        assert_eq!(area.st.units[0].mode, pmode::SKILL1);
        assert_eq!(area.st.units[0].target, Some(1));
        assert_eq!(area.st.combat.current_skill[&0], SMITE);
        assert_eq!(area.st.units[0].stat(cstat::PIERCE_IDX), 1);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn melee_arrival_consumes_the_order_when_the_target_disappears() {
    let (mut area, _) = inventory_moves::loot_area(&[]);
    let mut game = game();
    area.relocate_player(0, 90, 100);
    game.clients[0].unit.as_mut().unwrap().position = (90, 100);
    let request = area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).unwrap();
    crate::item::walk::start_skill(&mut area, &mut game, request);
    assert!(matches!(area.st.units[0].mode, pmode::WALK | pmode::RUN));
    area.st.combat.summon.freed.insert(1);
    for _ in 0..200 {
        let arrivals = crate::item::walk::step(&mut area.st, &mut game);
        if !arrivals.is_empty() {
            assert_eq!(arrivals, [request]);
            area.retry_interact(&mut game, request);
            break;
        }
    }
    assert!(!area.st.pending_interacts.contains_key(&0));
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
    assert!(!area.st.combat.current_skill.contains_key(&0));
    assert!(area.st.units[0].combat_queue.is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hit_recovery_and_block_leave_the_pickup_pending_through_idle() {
    for (flags, mode) in [(4, pmode::GETHIT), (0x10, pmode::BLOCK)] {
        let (mut area, _) = inventory_moves::loot_area(&[]);
        let mut game = game();
        let guid = area.st.loot.as_mut().unwrap().place(&mut area.st.map, *b"hp1 ", (90, 100), 1, true, None).unwrap();
        assert!(area.interact_and_walk(&mut game, 0, u32::from(UNIT_ITEM), guid, true).1);
        area.st.frame = 20;
        if mode == pmode::GETHIT {
            area.with_ctx(|ctx| ctx.set_state(0, STATE_STUNNED, true));
        }
        hit(&mut area, flags);
        assert_eq!(area.st.units[0].mode, mode);
        area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
        assert_eq!(area.st.units[0].mode, mode);
        area.with_ctx(|ctx| ctx.player_end_anim(0));
        assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
        assert!(crate::item::walk::step(&mut area.st, &mut game).is_empty());
        assert_eq!(area.st.pending_interacts[&0], WalkRequest::interact(0, UNIT_ITEM, guid, true));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn held_item_refuses_recovery_and_block_but_consumes_the_block_cooldown() {
    let (mut area, _) = inventory_moves::loot_area(&[(b"hp1 ", |item| inventory_moves::on_cursor(None)(item))]);
    let request = queue_object(&mut area);
    area.st.frame = 20;
    area.st.units[0].mode = pmode::RUN;
    area.st.units[0].set(cstat::FASTERBLOCKRATE, 16);
    area.with_ctx(|ctx| ctx.set_state(0, STATE_STUNNED, true));
    hit(&mut area, 4);
    assert_eq!(area.st.units[0].mode, pmode::RUN);
    hit(&mut area, 0x10);
    assert_eq!(area.st.units[0].mode, pmode::RUN);
    assert_eq!(area.st.units[0].stat(cstat::LASTBLOCKFRAME), 20);
    assert_eq!(area.st.pending_interacts[&0], request);

    area.st.loot.as_mut().unwrap().inventory(0).items.clear();
    area.st.frame = 37;
    hit(&mut area, 0x10);
    assert_eq!(area.st.units[0].mode, pmode::RUN);
    assert_eq!(area.st.units[0].stat(cstat::LASTBLOCKFRAME), 20);
    area.st.frame = 38;
    hit(&mut area, 0x10);
    assert_eq!(area.st.units[0].mode, pmode::BLOCK);
    assert_eq!(area.st.units[0].stat(cstat::LASTBLOCKFRAME), 38);
    assert_eq!(area.st.pending_interacts[&0], request);

    // A block refused by the current mode also spends the cooldown.
    area.st.frame = 56;
    hit(&mut area, 0x4010);
    assert_eq!(area.st.units[0].stat(cstat::LASTBLOCKFRAME), 38);
    hit(&mut area, 0x8000);
    assert_eq!(area.st.units[0].stat(cstat::LASTBLOCKFRAME), 56);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn only_an_accepted_unit_attack_replaces_the_pending_object() {
    let (mut area, _) = inventory_moves::loot_area(&[(b"hp1 ", |item| inventory_moves::on_cursor(None)(item))]);
    let game = game();
    let request = queue_object(&mut area);
    area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
    assert_eq!(area.st.pending_interacts[&0], request);
    area.st.loot.as_mut().unwrap().inventory(0).items.clear();
    area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID + 1);
    assert_eq!(area.st.pending_interacts[&0], request);
    area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
    assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
    assert!(!area.st.pending_interacts.contains_key(&0));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn static_field_checks_the_aim_before_arming_its_area_effect() {
    use crate::path::{COLLIDE_DOOR, COLLIDE_MISSILE_BARRIER, COLLIDE_WALL};

    const STATIC_FIELD: i32 = 42;
    let (mut area, targets) = summon_tests::class_area(1, &[(STATIC_FIELD, 1)], 20, &[(103, 100)]);
    let mut game = game();
    game.clients[0].class = 1;
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    area.select_skill(0, STATIC_FIELD, false);
    let victim = targets[0] as usize;
    let hp = area.st.units[victim].stat(stat::HITPOINTS);

    // The line from (106,103) to (100,100) visits (103,102). The opposite
    // direction visits (103,101), and the nearby victim is on neither ray.
    for obstruction in [COLLIDE_DOOR, COLLIDE_MISSILE_BARRIER] {
        *area.map_mut().cell_at_mut(103, 102).unwrap() |= obstruction;
        area.player_right_skill_at(&game, 0, 106, 103);
        assert_eq!(area.st.combat.sorc.cursor[&0], (106, 103));
        assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
        assert!(!area.st.combat.current_skill.contains_key(&0));
        for _ in 0..20 {
            step_player(&mut area);
        }
        assert_eq!(area.st.units[0].stat(cstat::MANA), 100 << 8);
        assert_eq!(area.st.units[victim].stat(stat::HITPOINTS), hp);
        *area.map_mut().cell_at_mut(103, 102).unwrap() &= !obstruction;
    }

    // A movement-only wall leaves the cast clear.
    *area.map_mut().cell_at_mut(103, 102).unwrap() |= COLLIDE_WALL;
    area.player_right_skill_at(&game, 0, 106, 103);
    assert_eq!(area.st.units[0].mode, pmode::CAST);
    let [marker, end] = swing_timers(&area);
    assert!(marker > area.st.frame as i32 && marker < end);
    while (area.st.frame as i32) < marker {
        step_player(&mut area);
    }
    assert!(area.st.units[0].stat(cstat::MANA) < 100 << 8);
    assert!(area.st.units[victim].stat(stat::HITPOINTS) < hp);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn lightning_can_replace_a_released_nova_before_cast_end() {
    const NOVA: i32 = 48;
    const LIGHTNING: i32 = 49;
    let (mut area, targets) = summon_tests::class_area(1, &[(NOVA, 1), (LIGHTNING, 1)], 20, &[(104, 100)]);
    let mut game = game();
    game.clients[0].class = 1;
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    area.select_skill(0, NOVA, false);
    area.player_right_skill_at(&game, 0, 104, 100);
    let [release, end] = swing_timers(&area);
    assert!(release > 0 && release < end);
    area.select_skill(0, LIGHTNING, false);
    while (area.st.frame as i32) < release {
        step_player(&mut area);
    }
    let missiles = |area: &Area, id| area.st.combat.flights.values().filter(|flight| flight.missile == id).count();
    let nova = missiles(&area, 90);
    assert!(nova > 0);
    let mut game_seed = area.st.combat.game_seed.read();
    let pending = queue_object(&mut area);
    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, true));
    assert!(area.player_attack_hand(&game, 0, 0x0D, UNIT_MONSTER, ZOMBIE_GUID).is_none());
    assert_eq!(area.st.units[0].mode, pmode::CAST);
    assert_eq!(area.st.pending_interacts[&0], pending);
    assert_eq!(swing_timers(&area)[1], end);

    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, false));
    assert!(area.player_attack_hand(&game, 0, 0x0D, UNIT_MONSTER, ZOMBIE_GUID).is_none());
    assert_eq!(area.st.units[0].mode, pmode::SEQUENCE);
    assert_eq!(area.st.units[0].target, Some(targets[0]));
    assert!(!area.st.pending_interacts.contains_key(&0));
    let [bolt, sequence_end] = swing_timers(&area);
    assert!(release < bolt && bolt < sequence_end && end < sequence_end);
    while (area.st.frame as i32) < bolt - 1 {
        step_player(&mut area);
    }
    assert_eq!(area.st.combat.game_seed.read(), game_seed);
    step_player(&mut area);
    game_seed.draw();
    assert_eq!(area.st.combat.game_seed.read(), game_seed);
    while (area.st.frame as i32) < sequence_end - 1 {
        step_player(&mut area);
    }
    assert_eq!(area.st.units[0].mode, pmode::SEQUENCE);
    assert_eq!(missiles(&area, 90), nova);
    assert_eq!(missiles(&area, 98), 1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn lightning_can_restart_on_another_target_after_release() {
    const LIGHTNING: i32 = 49;
    let (mut area, targets) = summon_tests::class_area(1, &[(LIGHTNING, 1)], 20, &[(104, 100), (100, 106)]);
    let mut game = game();
    game.clients[0].class = 1;
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    area.select_skill(0, LIGHTNING, false);
    area.player_right_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
    let [release, end] = swing_timers(&area);
    assert!(release > 0 && release + 1 < end);
    while (area.st.frame as i32) <= release {
        step_player(&mut area);
    }
    let bolts = |area: &Area| area.st.combat.flights.values().filter(|flight| flight.missile == 98).count();
    assert_eq!(bolts(&area), 1);
    let pending = queue_object(&mut area);
    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, true));
    area.player_right_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID + 1);
    assert_eq!(area.st.units[0].target, Some(targets[0]));
    assert_eq!(area.st.pending_interacts[&0], pending);
    assert_eq!(swing_timers(&area)[1], end);

    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, false));
    area.player_right_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID + 1);
    assert_eq!(area.st.units[0].target, Some(targets[1]));
    assert!(!area.st.pending_interacts.contains_key(&0));
    let [next_release, next_end] = swing_timers(&area);
    assert_eq!([next_release, next_end], [release, end].map(|frame| frame + area.st.frame as i32));
    while (area.st.frame as i32) < next_end - 1 {
        step_player(&mut area);
    }
    assert_eq!(area.st.units[0].mode, pmode::SEQUENCE);
    assert_eq!(bolts(&area), 2);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_second_teleport_replaces_the_pending_cast_and_pays_only_at_its_own_marker() {
    const TELEPORT: i32 = 54;
    const MANA: i32 = 100 << 8;
    for aim in [(110, 96), (106, 100)] {
        let (mut area, _) = summon_tests::class_area(1, &[(TELEPORT, 1)], 20, &[(104, 100)]);
        let mut game = game();
        game.clients[0].class = 1;
        let vitals = game.clients[0].unit.as_mut().unwrap();
        vitals.mana = MANA;
        vitals.max_mana = MANA;
        area.select_skill(0, TELEPORT, false);
        area.player_right_skill_at(&game, 0, 110, 96);
        let [first, end] = swing_timers(&area);
        assert!(first > 1 && end > first);
        while (area.st.frame as i32) < first - 1 {
            step_player(&mut area);
        }

        // A protected cast keeps both timers. Once interruptible the repeat
        // replaces both, even if it is aimed at the same spot.
        area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, true));
        area.player_right_skill_at(&game, 0, aim.0, aim.1);
        assert_eq!(swing_timers(&area), [first, end]);
        area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, false));
        area.player_right_skill_at(&game, 0, aim.0, aim.1);
        let [release, finish] = [first, end].map(|frame| frame + area.st.frame as i32);
        assert_eq!(swing_timers(&area), [release, finish]);
        while (area.st.frame as i32) < release {
            assert_eq!(area.st.units[0].pos, (100, 100));
            assert_eq!(area.st.units[0].stat(cstat::MANA), MANA);
            step_player(&mut area);
        }
        assert_eq!(area.st.units[0].pos, aim);
        while (area.st.frame as i32) < finish {
            assert_eq!(area.st.units[0].mode, pmode::CAST);
            step_player(&mut area);
        }
        assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
        assert_eq!(area.st.units[0].stat(cstat::MANA), MANA - (24 << 8));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn teleport_can_replace_lightning_before_the_sequence_ends() {
    const LIGHTNING: i32 = 49;
    const TELEPORT: i32 = 54;
    let (mut area, targets) = summon_tests::class_area(1, &[(LIGHTNING, 1), (TELEPORT, 1)], 20, &[(104, 100)]);
    let mut game = game();
    game.clients[0].class = 1;
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    area.select_skill(0, LIGHTNING, false);
    area.player_right_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
    assert_eq!(area.st.units[0].mode, pmode::SEQUENCE);
    let [release, end] = swing_timers(&area);
    assert!(release > 0 && release < end - 1);
    while (area.st.frame as i32) < end - 1 {
        step_player(&mut area);
    }
    assert!(area.st.combat.do_done.contains(&0));

    area.select_skill(0, TELEPORT, false);
    let pending = queue_object(&mut area);
    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, true));
    area.player_right_skill_at(&game, 0, 110, 96);
    assert_eq!(area.st.combat.current_skill[&0], LIGHTNING);
    assert_eq!(area.st.units[0].target, Some(targets[0]));
    assert_eq!(swing_timers(&area)[1], end);

    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, false));
    area.player_right_skill_at(&game, 0, 110, 96);
    assert_eq!(area.st.combat.current_skill[&0], TELEPORT);
    assert_eq!(area.st.units[0].mode, pmode::CAST);
    assert_eq!(area.st.units[0].target, None);
    assert_eq!(area.st.pending_interacts[&0], pending);
    let [marker, cast_end] = swing_timers(&area);
    assert!(end < marker && marker < cast_end);
    // The superseded sequence end must not idle the player before the new marker.
    while (area.st.frame as i32) < marker {
        assert_eq!(area.st.units[0].mode, pmode::CAST);
        assert_eq!(area.st.units[0].pos, (100, 100));
        step_player(&mut area);
    }
    assert_eq!(area.st.units[0].pos, (110, 96));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn static_field_interrupts_knockback_and_keeps_the_cast_point() {
    const STATIC_FIELD: i32 = 42;
    let (mut area, targets) = summon_tests::class_area(1, &[(STATIC_FIELD, 6)], 100, &[(102, 100)]);
    let mut game = game();
    game.clients[0].class = 1;
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    area.select_skill(0, STATIC_FIELD, false);
    let mut walk = DynamicPath::new_player(100, 100, area.map().room_at(100, 100), 2);
    walk.fixed[0] -= 0x4000;
    walk.set_velocities(0x600);
    area.mirror_player_path(0, &walk);
    hit(&mut area, 8);
    area.with_ctx(|ctx| assert!(ctx.player_knockback_step(0).is_none()));
    area.sync_players_out(&mut game);
    let moving = area.take_player_combat_path(0).unwrap();
    assert_ne!(moving.fixed, walk.fixed);
    assert_eq!(area.st.units[0].mode, pmode::KNOCKBACK);

    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, true));
    area.player_right_skill_at(&game, 0, 110, 96);
    assert_eq!(area.st.units[0].mode, pmode::KNOCKBACK);
    assert_eq!(area.take_player_combat_path(0).unwrap().target, moving.target);

    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, false));
    area.player_right_skill_at(&game, 0, 110, 96);
    area.write_back_command_costs(&mut game, 0);
    area.sync_players_out(&mut game);
    assert_eq!(game.clients[0].unit.unwrap().path_sp1, Some((110, 96)));
    let [release, end] = swing_timers(&area);
    assert!(release > 0 && release < end);
    while (area.st.frame as i32) < end {
        assert_eq!(area.st.units[0].mode, pmode::CAST);
        area.with_ctx(|ctx| assert!(ctx.player_knockback_step(0).is_none()));
        step_player(&mut area);
    }
    assert!(area.st.combat.sorc.log.iter().any(|e| matches!(e,
        skill_sor::SorcEvent::StaticField { victim, drain, .. } if *victim == targets[0] && *drain > 0)));
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
    let stopped = area.take_player_combat_path(0).unwrap();
    assert_eq!((stopped.fixed, stopped.points, stopped.velocity_xy), (moving.fixed, moving.points, moving.velocity_xy));
    assert_eq!(stopped.target, [110, 96]);
    assert!(stopped.target_unit.is_none());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn lightning_can_interrupt_knockback_before_landing() {
    const LIGHTNING: i32 = 49;
    let (mut area, targets) = summon_tests::class_area(1, &[(LIGHTNING, 1)], 20, &[(104, 100)]);
    let mut game = game();
    game.clients[0].class = 1;
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    area.select_skill(0, LIGHTNING, false);
    let mut walk = DynamicPath::new_player(100, 100, area.map().room_at(100, 100), 2);
    walk.fixed[0] -= 0x4000;
    walk.set_velocities(0x600);
    area.mirror_player_path(0, &walk);
    hit(&mut area, 8);
    assert_eq!(area.st.units[0].mode, pmode::KNOCKBACK);

    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, true));
    assert!(area.player_attack_hand(&game, 0, 0x0D, UNIT_MONSTER, ZOMBIE_GUID).is_none());
    assert_eq!(area.st.units[0].mode, pmode::KNOCKBACK);
    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, false));
    assert!(area.player_attack_hand(&game, 0, 0x0D, UNIT_MONSTER, ZOMBIE_GUID).is_none());
    assert_eq!(area.st.units[0].mode, pmode::SEQUENCE);
    assert_eq!(area.st.units[0].target, Some(targets[0]));
    let [release, end] = swing_timers(&area);
    assert!(release > 0 && release < end);
    while (area.st.frame as i32) < release {
        area.with_ctx(|ctx| assert!(ctx.player_knockback_step(0).is_none()));
        step_player(&mut area);
    }
    assert_eq!(area.st.units[0].path.dynamic.as_ref().unwrap().fixed, walk.fixed);
    assert_eq!(area.st.combat.flights.values().filter(|flight| flight.missile == 98).count(), 1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn point_cast_keeps_the_request_but_unit_cast_clears_it() {
    const FIRE_BOLT: i32 = 36;
    let (mut area, _) = summon_tests::class_area(1, &[(FIRE_BOLT, 1)], 20, &[(102, 100)]);
    let mut game = game();
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.mana = 50 << 8;
    vitals.max_mana = vitals.mana;
    area.st.combat.right_skill.insert(0, FIRE_BOLT);
    let request = queue_object(&mut area);
    area.player_right_skill_at(&game, 0, 102, 100);
    assert_eq!(area.st.units[0].mode, pmode::CAST);
    area.with_ctx(|ctx| ctx.player_end_anim(0));
    assert_eq!(area.st.pending_interacts[&0], request);
    area.player_right_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
    assert_eq!(area.st.units[0].mode, pmode::CAST);
    assert!(!area.st.pending_interacts.contains_key(&0));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn iron_golem_shows_the_item_only_while_visible_on_the_ground() {
    use d2_gs::skill_casts::{CastPacket, parse_cast};

    let (mut area, _) = summon_tests::class_area(2, &[(90, 1)], 20, &[]);
    split_rooms(&mut area, 98);
    area.st.map.adjacent = vec![vec![0, 1], vec![1, 0]];
    area.st.map_rooms = true;
    let mut loot = crate::item::ground::Loot::new(inventory_moves::loot_data(), 0);
    let sword = loot.place(&mut area.st.map, *b"ssd ", (96, 100), 0, true, None).unwrap();
    area.st.loot = Some(loot);
    area.st.combat.right_skill.insert(0, 90);
    let mut game = game();
    game.clients[0].unit.as_mut().unwrap().path_sp1 = Some((105, 107));
    let mut observer = observer_client(0xFFFF).client;
    observer.room = Some(1);
    game.clients.push(observer);
    area.with_ctx(|ctx| ctx.player_attack_hand(0, 0x0D, u32::from(UNIT_ITEM), sword));

    assert!(player_parts(&area.st, &game, 0, &area.st.units[0]).mode.is_empty());
    let cast = |area: &Area, game: &Game| {
        let parts = player_parts(&area.st, game, 1, &area.st.units[0]);
        parse_cast(&parts.mode[0]).unwrap().0
    };
    assert!(matches!(cast(&area, &game), CastPacket::AtPoint { skill: 90, x: 105, y: 107, .. }));
    game.clients[1].adjacent_rooms.push(0);
    assert!(matches!(cast(&area, &game), CastPacket::OnUnit {
        queued: false, skill: 90, level: 1, target_type: UNIT_ITEM, target_id, ..
    } if target_id == sword));

    // Another player can pick up the item before the cast takes effect.
    area.st.loot.as_mut().unwrap().take_from_ground(&mut area.st.map, 0);
    assert!(matches!(cast(&area, &game), CastPacket::AtPoint { skill: 90, x: 105, y: 107, .. }));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn telekinesis_shows_the_object_only_to_observers_of_its_room() {
    use d2_gs::skill_casts::{CastPacket, parse_cast};

    let (mut area, _) = summon_tests::class_area(1, &[(43, 1)], 20, &[]);
    split_rooms(&mut area, 98);
    area.st.map.adjacent = vec![vec![0, 1], vec![1, 0]];
    area.st.map_rooms = true;
    area.st.combat.summon.set_skill_object(0x55, (96, 100), true);
    area.st.combat.right_skill.insert(0, 43);
    let mut game = game();
    game.clients[0].unit.as_mut().unwrap().path_sp1 = Some((105, 107));
    let mut observer = observer_client(0xFFFF).client;
    observer.room = Some(1);
    game.clients.push(observer);
    area.with_ctx(|ctx| ctx.player_attack_hand(0, 0x0D, u32::from(skill_sor::UNIT_OBJECT), 0x55));

    let caster = &area.st.units[0];
    assert!(player_parts(&area.st, &game, 0, caster).mode.is_empty());
    let cast = |game: &Game| {
        let parts = player_parts(&area.st, game, 1, caster);
        parse_cast(&parts.mode[0]).unwrap().0
    };
    assert!(matches!(cast(&game), CastPacket::AtPoint { skill: 43, x: 105, y: 107, .. }));
    game.clients[1].adjacent_rooms.push(0);
    assert!(matches!(cast(&game), CastPacket::OnUnit { skill: 43, target_type: 2, target_id: 0x55, .. }));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn telekinesis_reveal_after_object_activation_uses_retained_sp1() {
    use d2_gs::skill_casts::{CastPacket, parse_cast};

    let (mut area, _) = summon_tests::class_area(1, &[(43, 1)], 20, &[]);
    area.st.combat.summon.set_skill_object(0x55, (102, 100), true);
    area.st.combat.right_skill.insert(0, 43);
    let mut game = game();
    game.clients[0].unit.as_mut().unwrap().path_sp1 = Some((105, 107));
    let mut observer = observer_client(0xFFFF).client;
    observer.room = Some(2);
    game.clients.push(observer);
    area.with_ctx(|ctx| ctx.player_attack_hand(0, 0x0D, u32::from(skill_sor::UNIT_OBJECT), 0x55));
    area.write_back_command_costs(&mut game, 0);
    area.clear_update_data();
    area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
    assert_eq!(area.st.combat.summon.object_operates, [(0, 0x55)]);

    // The destination observer first sees the caster during the remaining animation.
    let caster = &mut area.st.units[0];
    caster.room = Some(2);
    caster.pos = (120, 110);
    let reveal = player_init_messages(&area.st, &game, 1, &area.st.units[0], None);
    assert!(matches!(parse_cast(&reveal[0]).unwrap().0,
        CastPacket::AtPoint { queued: false, skill: 43, x: 105, y: 107, .. }));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn telekinesis_uses_a_unit_order_even_for_static_positions() {
    const TELEKINESIS: i32 = 43;
    for kind in [UNIT_ITEM, skill_sor::UNIT_OBJECT] {
        let (mut area, _) = summon_tests::class_area(1, &[(TELEKINESIS, 1)], 20, &[]);
        let guid = if kind == UNIT_ITEM {
            let mut loot = crate::item::ground::Loot::new(inventory_moves::loot_data(), 0);
            let guid = loot.place(&mut area.st.map, *b"hp1 ", (102, 100), 1, true, None).unwrap();
            area.st.loot = Some(loot);
            guid
        } else {
            area.st.combat.summon.set_skill_object(0x55, (102, 100), true);
            0x55
        };
        area.st.combat.right_skill.insert(0, TELEKINESIS);
        let request = queue_object(&mut area);
        area.with_ctx(|ctx| ctx.player_attack_hand(0, 0x0D, u32::from(kind), guid + 1));
        assert_eq!(area.st.pending_interacts[&0], request);
        area.with_ctx(|ctx| ctx.player_attack_hand(0, 0x0D, u32::from(kind), guid));
        assert_eq!(area.st.units[0].mode, pmode::CAST);
        assert!(!area.st.pending_interacts.contains_key(&0));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn targeted_reactions_clear_only_after_interruption_succeeds() {
    for (flags, mode) in [(8, pmode::KNOCKBACK), (0x80, pmode::SKILL1), (0x100, pmode::SKILL1), (2, pmode::DEATH)] {
        let mut area = area_with_zombie();
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.combat.skill_levels.insert(0, [(13, 1), (18, 1)].into());
        skill_cast::apply_passive_skills(&mut area.st, 0);
        let request = queue_object(&mut area);
        area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, true));
        hit(&mut area, flags);
        assert_eq!(area.st.pending_interacts[&0], request);
        area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, false));
        hit(&mut area, flags);
        assert_eq!(area.st.units[0].mode, mode);
        assert!(!area.st.pending_interacts.contains_key(&0));
    }
}

#[test]
fn hit_recovery_keeps_the_interrupted_knockback_path_visible() {
    let mut area = melee_area();
    area.st.combat.rules = Some(CombatRules::default());
    let mut walk = DynamicPath::new_player(100, 100, area.map().room_at(100, 100), 2);
    walk.fixed[0] -= 0x4000;
    walk.set_velocities(0x600);
    walk.set_sp1(110, 100);
    area.mirror_player_path(0, &walk);

    hit(&mut area, 8);
    assert_eq!(area.st.units[0].mode, pmode::KNOCKBACK);
    area.with_ctx(|ctx| ctx.set_state(0, STATE_STUNNED, true));
    hit(&mut area, 4);
    assert_eq!(area.st.units[0].mode, pmode::GETHIT);
    let path = area.take_player_combat_path(0).expect("knockback path during recovery");
    assert_eq!((path.fixed, path.target, path.points), (walk.fixed, [97, 100], 1));
    assert_eq!((path.velocity, path.velocity_xy), (0x1000, [-0x6000, 0]));

    area.with_ctx(|ctx| assert!(ctx.player_knockback_step(0).is_none()));
    area.with_ctx(|ctx| ctx.player_end_anim(0));
    let stopped = area.take_player_combat_path(0).unwrap();
    assert_eq!((stopped.fixed, stopped.target, stopped.points), (path.fixed, path.target, path.points));
    assert!(area.take_player_combat_path(0).is_none());
}

#[test]
fn blocked_knockback_keeps_its_path_type_until_the_next_walk() {
    let mut area = melee_area();
    area.st.combat.rules = Some(CombatRules::default());
    // The attacker is east of the player. The first westward step meets a wall.
    *area.map_mut().cell_at_mut(98, 100).unwrap() |= crate::path::COLLIDE_WALL;
    let mut path = DynamicPath::new_player(100, 100, area.map().room_at(100, 100), 2);
    path.fixed[1] += 0x2000;
    path.set_velocities(0x600);
    path.set_sp1(110, 100);
    path.points = 2;
    path.point_index = 1;
    let origin = path.fixed;
    area.mirror_player_path(0, &path);
    hit(&mut area, 8);
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
    assert!(area.st.combat.knockback_ended.contains(&0));
    let mut path = area.take_player_combat_path(0).expect("blocked knockback returns its path");
    assert!(area.take_player_combat_path(0).is_none());
    assert_eq!(path.fixed, origin);
    assert_eq!(path.saved_target, [102, 100]);
    assert_eq!((path.target, path.points, path.point_index), ([100, 100], 0, 0));
    assert_eq!((path.path_type, path.flags & 0x7ff00), (8, 0x1e600));
    path.restore_velocity_and_path_type();
    assert_eq!((path.path_type, path.velocity), (7, 0x600));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn knockback_retries_a_new_pickup_at_the_final_cell() {
    let (mut area, _) = inventory_moves::loot_area(&[]);
    let mut game = game();
    queue_object(&mut area);
    hit(&mut area, 8);
    assert_eq!(area.st.units[0].mode, pmode::KNOCKBACK);
    assert!(!area.st.pending_interacts.contains_key(&0));

    // The occupied cursor refuses the new approach. The item comes within reach
    // only at the last cell of the displacement from (100, 100) to (97, 100).
    let loot = area.st.loot.as_mut().unwrap();
    inventory_moves::carry(loot, b"hp1 ", inventory_moves::on_cursor(None));
    let guid = loot.place(&mut area.st.map, *b"hp1 ", (93, 100), 1, true, None).unwrap();
    assert!(!area.interact_and_walk(&mut game, 0, u32::from(UNIT_ITEM), guid, true).1);
    hit(&mut area, 8);
    assert_eq!(area.st.pending_interacts[&0].guid, guid);
    area.st.loot.as_mut().unwrap().inventory(0).items.clear();
    for _ in 0..50 {
        area.game_loop(&mut game).unwrap();
        if area.st.units[0].mode != pmode::KNOCKBACK {
            break;
        }
        assert_eq!(area.st.pending_interacts[&0].guid, guid);
    }
    assert_eq!(game.clients[0].unit.as_ref().unwrap().position, (97, 100));
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
    assert!(!area.st.pending_interacts.contains_key(&0));
    let inventory = area.st.loot.as_mut().unwrap().inventory(0);
    assert_eq!(inventory.items[inventory.hand_item().unwrap()].guid, guid);
}

const CLAW_SEQUENCE: i32 = 326;
const OTHER_CLAW_SEQUENCE: i32 = 327;

// Mirrors an SQ claw row: seqnum 16, interrupt and UseAttackRate set, stfunc 23, dofunc 35.
fn claw_sequence_area(dual: bool, d2r: bool, seqinput: i32) -> Area {
    let mut area = melee_area();
    if d2r {
        area.st.rules.native_d2r = true;
    }
    let row = SkillRow {
        anim: pmode::SEQUENCE as i32, seqnum: 16, seqinput, srvstfunc: 23, srvdofunc: 35,
        srvmissile: [-1; 4], delay: -1, flags: (0x80 << 24) | (1 << 19) | 0x400,
        aurastate: 122, aurastat: [100; 6], ..Default::default()
    };
    let mut rows = vec![SkillRow::default(); 328];
    rows[CLAW_SEQUENCE as usize] = row;
    rows[OTHER_CLAW_SEQUENCE as usize] = row;
    let classes = vec![ClassLevel::default(); 7];
    area.st.combat.rules = Some(CombatRules { classes, skills: rows.into(), ..Default::default() });
    area.st.rules.states.flags.resize(200, 0);
    area.st.rules.states.stats.resize(400, Default::default());
    area.st.units[0].class = 6;
    area.st.units[0].class_id = 6;
    for skill in [CLAW_SEQUENCE, OTHER_CLAW_SEQUENCE] {
        area.st.combat.set_player_skill(0, skill, 1);
    }
    area.st.units[1].set(stat::HITPOINTS, 1000 << 8);
    let claw = |guid| Equipped {
        guid,
        profile: WeaponProfile { types: vec![crate::item::tables::item_type::WEAPON], ..Default::default() },
        ..Default::default()
    };
    let arms = Arms {
        weapon: Some(claw(1)),
        other: dual.then(|| claw(2)),
        weapon_anim_class: if dual { 13 } else { 12 },
        sequence: AnimRecord { speed: 256, ..AnimRecord::default_record() },
        ..Default::default()
    };
    area.st.combat.arms.insert(0, arms);
    area
}

/// Issue the unit command each tick in `repeats` and return the ticks on which strikes ran.
fn claw_strikes(area: &mut Area, repeats: &[u32], until: u32) -> Vec<u32> {
    let repeat = |area: &mut Area| {
        area.player_right_attack(&game(), 0, UNIT_MONSTER, ZOMBIE_GUID);
    };
    area.select_skill(0, CLAW_SEQUENCE, false);
    repeat(area);
    assert_eq!((area.st.units[0].mode, area.st.combat.current_skill.get(&0)), (pmode::SEQUENCE, Some(&CLAW_SEQUENCE)));
    for tick in 1..=until {
        step_player(area);
        if repeats.contains(&tick) {
            repeat(area);
        }
    }
    area.st.combat.ass.log.iter().filter_map(|e| match e {
        AssEvent::Skill { frame, func: 35, .. } => Some(*frame),
        _ => None,
    }).collect()
}

#[test]
fn repeating_a_sequence_skill_keeps_its_pending_strikes() {
    let mut failures = Vec::new();
    for d2r in [false, true] {
        for (dual, repeats, strikes) in [
            (false, &[7][..], &[9][..]),
            (false, &[1, 3, 5, 7, 8], &[9]),
            (true, &[7], &[9, 15]),
            (true, &[10], &[9, 15]),
            (true, &[1, 3, 5, 7, 10, 12, 14], &[9, 15]),
        ] {
            let mut area = claw_sequence_area(dual, d2r, 0);
            let ran = claw_strikes(&mut area, repeats, 40);
            if (ran.as_slice(), area.st.units[0].mode) != (strikes, pmode::NEUTRAL) {
                failures.push(format!("d2r {d2r}, dual {dual}, repeats {repeats:?}: strikes {ran:?}, want {strikes:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn a_sequence_skill_restarts_once_its_last_strike_has_run() {
    for d2r in [false, true] {
        for (dual, last) in [(false, 9), (true, 15)] {
            let mut area = claw_sequence_area(dual, d2r, 0);
            claw_strikes(&mut area, &[], last);
            let timers = swing_timers(&area);
            area.player_right_attack(&game(), 0, UNIT_MONSTER, ZOMBIE_GUID);
            assert_ne!(swing_timers(&area), timers, "d2r {d2r}, dual {dual}");
            assert!(!area.st.combat.do_done.contains(&0));
        }
    }
}

#[test]
fn another_skill_or_an_input_sequence_still_replaces_a_pending_strike() {
    for (seqinput, next) in [(0, OTHER_CLAW_SEQUENCE), (10, CLAW_SEQUENCE)] {
        let mut area = claw_sequence_area(false, false, seqinput);
        claw_strikes(&mut area, &[], 7);
        let timers = swing_timers(&area);
        area.select_skill(0, next, false);
        area.player_right_attack(&game(), 0, UNIT_MONSTER, ZOMBIE_GUID);
        assert_eq!(area.st.combat.current_skill[&0], next);
        assert_ne!(swing_timers(&area), timers, "seqinput {seqinput}, next {next}");
    }
}
